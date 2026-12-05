//! Property tests for the value model and operator semantics.

use std::cmp::Ordering;

use liberty_groq::{
    BinaryOp, DateTime, Key, LogicOp, MatchPattern, Object, PathPattern, RangeEnd, UnaryOp, Value,
    binary, equal, in_range, logical, partial_compare, short_circuit, total_compare, unary,
};
use proptest::prelude::*;

const BINARY_OPS: [BinaryOp; 14] = [
    BinaryOp::Equal,
    BinaryOp::NotEqual,
    BinaryOp::Less,
    BinaryOp::LessOrEqual,
    BinaryOp::Greater,
    BinaryOp::GreaterOrEqual,
    BinaryOp::In,
    BinaryOp::Match,
    BinaryOp::Add,
    BinaryOp::Subtract,
    BinaryOp::Multiply,
    BinaryOp::Divide,
    BinaryOp::Remainder,
    BinaryOp::Power,
];

fn finite_number() -> impl Strategy<Value = f64> {
    prop_oneof![
        any::<f64>().prop_filter("finite", |n| n.is_finite()),
        (-1_000i32..1_000).prop_map(f64::from),
        Just(0.0),
        Just(-0.0),
    ]
}

fn datetime() -> impl Strategy<Value = Value> {
    (-62_167_219_200_000i64..253_402_300_799_999)
        .prop_map(|millis| DateTime::from_millis(millis).map_or(Value::Null, Value::from))
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof!["[a-c.*]{0,6}", "[ a-zA-Z.*!-]{0,12}", any::<String>(),]
}

fn leaf() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::from),
        finite_number().prop_map(Value::from),
        text().prop_map(Value::from),
        datetime(),
        "[a-c*]{1,2}(\\.[a-c*]{1,2}){0,2}".prop_map(|p| Value::path(&p)),
    ]
}

fn value() -> impl Strategy<Value = Value> {
    leaf().prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(Value::from),
            prop::collection::vec(("[a-d]{1,2}", inner), 0..4).prop_map(|pairs| {
                let attributes: Object = pairs
                    .into_iter()
                    .map(|(name, value)| (Key::from(name), value))
                    .collect();
                Value::from(attributes)
            }),
        ]
    })
}

fn json() -> impl Strategy<Value = serde_json::Value> {
    let leaf = prop_oneof![
        Just(serde_json::Value::Null),
        any::<bool>().prop_map(serde_json::Value::from),
        any::<i64>().prop_map(serde_json::Value::from),
        finite_number().prop_map(serde_json::Value::from),
        any::<String>().prop_map(serde_json::Value::from),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(serde_json::Value::from),
            prop::collection::btree_map("[a-z]{0,3}", inner, 0..4)
                .prop_map(|map| { serde_json::Value::Object(map.into_iter().collect()) }),
        ]
    })
}

/// JSON equality with numbers compared by value, as the suite runner does.
fn json_equivalent(a: &serde_json::Value, b: &serde_json::Value) -> bool {
    use serde_json::Value as J;
    match (a, b) {
        (J::Number(x), J::Number(y)) => x.as_f64() == y.as_f64(),
        (J::Array(x), J::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| json_equivalent(x, y))
        }
        (J::Object(x), J::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .zip(y)
                    .all(|((kx, vx), (ky, vy))| kx == ky && json_equivalent(vx, vy))
        }
        _ => a == b,
    }
}

/// Two strings that often share a prefix, over characters on both sides of
/// the UTF-8/UTF-16 order split (Latin, CJK, U+E000..U+FFFF, astral), so
/// equal, prefix and late-difference pairs all come up.
fn string_pair() -> impl Strategy<Value = (String, String)> {
    let piece = "[a\u{e9}\u{4e2d}\u{e000}\u{fffd}\u{1f600}\u{10ffff}]{0,9}";
    prop_oneof![
        (piece, piece, piece).prop_map(|(prefix, a, b)| (prefix.clone() + &a, prefix + &b)),
        piece.prop_map(|text| (text.clone(), text)),
        (any::<String>(), any::<String>()),
    ]
}

proptest! {
    #[test]
    fn string_equality_is_utf16_equality((a, b) in string_pair()) {
        let utf16_equal = partial_compare(&Value::from(a.as_str()), &Value::from(b.as_str()))
            == Some(Ordering::Equal);
        prop_assert_eq!(equal(&Value::from(a.as_str()), &Value::from(b.as_str())), utf16_equal);
        let shared = Value::from(a);
        prop_assert!(equal(&shared, &shared.clone()));
    }

    #[test]
    fn total_compare_is_a_total_preorder(a in value(), b in value(), c in value()) {
        prop_assert_eq!(total_compare(&a, &a), Ordering::Equal);
        prop_assert_eq!(total_compare(&a, &b), total_compare(&b, &a).reverse());
        if total_compare(&a, &b).is_le() && total_compare(&b, &c).is_le() {
            prop_assert!(total_compare(&a, &c).is_le());
        }
    }

    #[test]
    fn sorting_is_ordered_and_stable(values in prop::collection::vec(value(), 0..24)) {
        let mut indexed: Vec<(usize, Value)> = values.into_iter().enumerate().collect();
        indexed.sort_by(|(_, a), (_, b)| total_compare(a, b));
        for pair in indexed.windows(2) {
            let [(i, a), (j, b)] = pair else { continue };
            let ordering = total_compare(a, b);
            prop_assert!(ordering.is_le());
            if ordering.is_eq() {
                prop_assert!(i < j, "equal values keep input order");
            }
        }
    }

    #[test]
    fn equality_is_symmetric_and_agrees_with_comparison(a in value(), b in value()) {
        prop_assert_eq!(equal(&a, &b), equal(&b, &a));
        if equal(&a, &b) && !a.is_null() {
            prop_assert_eq!(partial_compare(&a, &b), Some(Ordering::Equal));
        }
        prop_assert_eq!(partial_compare(&a, &b), partial_compare(&b, &a).map(Ordering::reverse));
    }

    #[test]
    fn json_round_trips(document in json()) {
        let back = Value::from(document.clone()).to_json();
        prop_assert!(json_equivalent(&document, &back), "{document} became {back}");
    }

    #[test]
    fn operators_never_panic_and_stay_finite(a in value(), b in value(), c in value()) {
        for op in BINARY_OPS {
            let result = binary(op, &a, &b);
            if let Value::Number(n) = result {
                prop_assert!(n.is_finite());
            }
        }
        prop_assert!(matches!(unary(UnaryOp::Not, &a), Value::Bool(_) | Value::Null));
        for op in [UnaryOp::Negate, UnaryOp::Plus] {
            let result = unary(op, &a);
            prop_assert!(
                matches!(result, Value::Null) || matches!(result, Value::Number(n) if n.is_finite()),
                "{op:?} gave {result:?}"
            );
        }
        for end in [RangeEnd::Inclusive, RangeEnd::Exclusive] {
            prop_assert!(matches!(in_range(&a, &b, &c, end), Value::Bool(_) | Value::Null));
        }
    }

    #[test]
    fn match_is_always_boolean(a in text(), b in text()) {
        let result = binary(BinaryOp::Match, &Value::from(a), &Value::from(b));
        prop_assert!(result.as_bool().is_some());
    }

    #[test]
    fn compiled_match_agrees_with_the_operator(a in value(), b in value()) {
        let compiled = MatchPattern::new(&b).is_some_and(|pattern| pattern.matches(&a));
        prop_assert_eq!(Value::Bool(compiled), binary(BinaryOp::Match, &a, &b));
    }

    #[test]
    fn short_circuit_agrees_with_full_logic(a in value(), b in value()) {
        for op in [LogicOp::And, LogicOp::Or] {
            let full = logical(op, &a, &b);
            if let Some(early) = short_circuit(op, &a) {
                prop_assert_eq!(early, full);
            }
        }
    }

    #[test]
    fn datetimes_parse_their_own_text(millis in -62_167_219_200_000i64..253_402_300_799_999) {
        let instant = DateTime::from_millis(millis);
        prop_assert!(instant.is_some());
        if let Some(instant) = instant {
            prop_assert_eq!(DateTime::parse(&instant.to_string()), Some(instant));
        }
    }

    #[test]
    fn parsers_never_panic(text in any::<String>(), path in "[a-z*.]{0,8}") {
        if let Some(instant) = DateTime::parse(&text) {
            prop_assert_eq!(DateTime::parse(&instant.to_string()), Some(instant));
        }
        // Without a wildcard, a pattern matches only its own text.
        for (pattern, subject) in [(&text, &path), (&path, &text)] {
            if PathPattern::new(pattern).matches(subject) {
                prop_assert!(pattern.contains('*') || pattern == subject);
            }
        }
    }

    /// The integer path (`itoa`, safe integers) and the float path agree:
    /// every number is written as `ryu-js` writes it. `ryu-js` is the
    /// production float formatter, not an independent reference; the oracle
    /// is the Node `JSON.stringify` table in `value/serialize.rs` (and
    /// `liberty-value`'s `tests/it/numbers.rs`).
    #[test]
    fn numbers_serialise_as_the_reference_writes_them(n in json_number()) {
        let written = Value::number(n).to_json_bytes(u64::MAX, None);
        let mut reference = ryu_js::Buffer::new();
        prop_assert_eq!(written.ok(), Some(reference.format_finite(n).as_bytes().to_vec()));
    }
}

/// Finite doubles of every kind: any bits, integers past 2^53, and
/// short decimals around the exponents where the notation switches
/// (`1e-7`, `1e+21`).
fn json_number() -> impl Strategy<Value = f64> {
    #[expect(
        clippy::cast_precision_loss,
        reason = "rounding is the point: integers past 2^53"
    )]
    let integer = any::<i64>().prop_map(|n| n as f64);
    let decimal = (1..1_000_i32, -30..30_i32)
        .prop_map(|(digits, exponent)| f64::from(digits) * 10_f64.powi(exponent));
    prop_oneof![
        any::<f64>().prop_filter("finite", |n| n.is_finite()),
        integer,
        decimal,
        any::<bool>().prop_map(|negative| if negative { -0.0 } else { 0.0 }),
    ]
}

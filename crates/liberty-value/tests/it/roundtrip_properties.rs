//! Parse and write against `serde_json`, on random JSON.

use liberty_value::{JsFormatter, NulCharacter, Value, json_nul_at};
use proptest::prelude::*;
use serde::Serialize as _;
use serde_json::Value as Json;

/// Random JSON whose numbers are `number`: any text, controls and non-BMP
/// characters included, nested up to 5 levels.
fn json(number: BoxedStrategy<Json>) -> impl Strategy<Value = Json> {
    let leaf = prop_oneof![
        Just(Json::Null),
        any::<bool>().prop_map(Json::Bool),
        number,
        any::<String>().prop_map(Json::String),
    ];
    leaf.prop_recursive(5, 96, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..8).prop_map(Json::Array),
            prop::collection::vec((any::<String>(), inner), 0..8)
                .prop_map(|entries| Json::Object(entries.into_iter().collect())),
        ]
    })
}

fn integers() -> BoxedStrategy<Json> {
    any::<i32>().prop_map(Json::from).boxed()
}

fn doubles() -> BoxedStrategy<Json> {
    any::<f64>()
        .prop_filter_map("finite", serde_json::Number::from_f64)
        .prop_map(Json::Number)
        .boxed()
}

/// Text dense in the characters a JSON string escapes (`"`, `\`, every
/// control), mixed with the ones it keeps (DEL, multi-byte, U+2028), after
/// 0 to 15 plain bytes so each escape lands at every offset of a word.
fn escape_dense_text() -> impl Strategy<Value = String> {
    let pieces = prop::collection::vec(
        prop_oneof![
            "[\\x00-\\x1f\"\\\\]",
            "[a\\x7f\u{e9}\u{4e2d}\u{2028}\u{1f680}]{1,20}",
        ],
        0..12,
    );
    (0..16_usize, pieces).prop_map(|(lead, pieces)| "a".repeat(lead) + &pieces.concat())
}

fn through_serde(value: &Value) -> String {
    let mut out = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut out, JsFormatter);
    value.serialize(&mut serializer).unwrap();
    String::from_utf8(out).unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// Without fractions, serde_json's output is `JSON.stringify`'s, so ours
    /// must reproduce it byte for byte.
    #[test]
    fn writes_back_exactly_what_serde_json_wrote(json in json(integers())) {
        let text = serde_json::to_string(&json).unwrap();
        let value: Value = text.parse().unwrap();
        prop_assert_eq!(value.to_json_string(), text);
    }

    /// Doubles survive parse → write → parse exactly.
    #[test]
    fn keeps_every_double_exactly(json in json(doubles())) {
        let value: Value = serde_json::to_string(&json).unwrap().parse().unwrap();
        let again: Value = value.to_json_string().parse().unwrap();
        prop_assert!(value.same_as(&again));
        prop_assert!(Value::try_from(&json).unwrap().same_as(&value));
    }

    /// The hand-written writer, the byte writer and serde with
    /// `JsFormatter` produce the same bytes.
    #[test]
    fn writes_the_same_text_every_way(json in json(doubles())) {
        let value = Value::try_from(&json).unwrap();
        let text = value.to_json_string();
        let mut bytes = Vec::new();
        value.write_json(&mut bytes);
        prop_assert_eq!(&String::from_utf8(bytes).unwrap(), &text);
        prop_assert_eq!(through_serde(&value), text);
    }

    /// Every escape except a decoded NUL remains valid in a stored key
    /// and in a nested string value. Invalid bytes must fail in either.
    #[test]
    fn checked_json_rejects_only_decoded_nul(text in escape_dense_text()) {
        for json in [serde_json::json!([{(text.clone()): 1}]), serde_json::json!({"a":[text]})] {
            let value = Value::try_from(&json).unwrap();
            let expected = if text.contains('\0') {
                Err(NulCharacter)
            } else {
                Ok(serde_json::to_string(&json).unwrap())
            };
            prop_assert_eq!(value.check_no_nul(), expected.as_ref().map(|_| ()).map_err(|e| *e));
            let serialized = serde_json::to_string(&json).unwrap();
            prop_assert_eq!(json_nul_at(&serialized).is_some(), text.contains('\0'), "{}", serialized);
            prop_assert_eq!(value.to_json_string_without_nul(), expected);
        }
    }

    /// `serde_json::Value` → `Value` → `serde_json::Value` is the identity.
    #[test]
    fn converts_to_and_from_serde_json(json in json(integers())) {
        let value = Value::try_from(&json).unwrap();
        prop_assert_eq!(Json::from(&value), json);
    }

    /// Strings escape exactly as serde_json escapes them, which is
    /// `JSON.stringify`'s escaping, in both writers.
    #[test]
    fn escapes_strings_like_serde_json(text in escape_dense_text()) {
        let expected = serde_json::to_string(&text).unwrap();
        let value = Value::from(text.as_str());
        let mut bytes = Vec::new();
        value.write_json(&mut bytes);
        prop_assert_eq!(value.to_json_string(), expected.as_str());
        prop_assert_eq!(bytes, expected.into_bytes());
    }

    /// A clone is equal and shares storage; equality is reflexive.
    #[test]
    fn clones_are_equal(json in json(doubles())) {
        let value = Value::try_from(&json).unwrap();
        let clone = value.clone();
        prop_assert!(value.same_as(&clone));
        prop_assert!(matches!(value, Value::Array(_) | Value::Object(_)) == value.ptr_eq(&clone));
    }
}

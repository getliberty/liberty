//! Conversion between [`Value`] and JSON.
//!
//! JSON has no datetime or path type: datetimes serialize as RFC 3339 strings
//! and paths as their pattern text, and JSON input never produces either.

use std::sync::Arc;

use super::{Key, Object, Value};

impl From<serde_json::Value> for Value {
    fn from(json: serde_json::Value) -> Self {
        match json {
            serde_json::Value::Null => Self::Null,
            serde_json::Value::Bool(b) => Self::Bool(b),
            serde_json::Value::Number(n) => n.as_f64().map_or(Self::Null, Self::number),
            serde_json::Value::String(s) => Self::String(Arc::from(s)),
            serde_json::Value::Array(items) => {
                Self::Array(items.into_iter().map(Self::from).collect())
            }
            serde_json::Value::Object(attributes) => Self::object(
                attributes
                    .into_iter()
                    .map(|(name, value)| (Key::from(name), Self::from(value)))
                    .collect::<Object>(),
            ),
        }
    }
}

impl From<&serde_json::Value> for Value {
    fn from(json: &serde_json::Value) -> Self {
        match json {
            serde_json::Value::Null => Self::Null,
            serde_json::Value::Bool(b) => Self::Bool(*b),
            serde_json::Value::Number(n) => n.as_f64().map_or(Self::Null, Self::number),
            serde_json::Value::String(s) => Self::String(Arc::from(s.as_str())),
            serde_json::Value::Array(items) => Self::Array(items.iter().map(Self::from).collect()),
            serde_json::Value::Object(attributes) => object_of(
                attributes
                    .iter()
                    .map(|(name, value)| (name.as_str(), value)),
                Self::from,
            ),
        }
    }
}

/// An object of `attributes`, each value converted by `convert`: the one
/// object both borrowed document conversions (JSON here, a stored value in
/// `stored`) build. O(attributes).
pub(super) fn object_of<'a, T: 'a>(
    attributes: impl Iterator<Item = (&'a str, &'a T)>,
    convert: impl Fn(&'a T) -> Value,
) -> Value {
    Value::object(
        attributes
            .map(|(name, value)| (Key::from(name), convert(value)))
            .collect::<Object>(),
    )
}

impl Value {
    /// This value as a `serde_json::Value`, written by the one JSON mapping
    /// (`impl Serialize for Value`, `value/serialize.rs`): integral numbers
    /// within the safe-integer range as JSON integers, datetimes and paths
    /// as strings. For tests and tools only: `serde_json`'s own writer
    /// prints numbers unlike `JSON.stringify` (`1e-6`), so client output is
    /// written by [`Value::to_json_bytes`] (or with
    /// `liberty_value::JsFormatter`), without building this copy.
    ///
    /// # Panics
    ///
    /// Never: `serde_json`'s value serializer refuses only non-string map
    /// keys and custom errors, and the mapping writes neither.
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::to_value(self)
            .unwrap_or_else(|error| unreachable!("a Value always maps to JSON: {error}"))
    }
}

impl From<&Value> for serde_json::Value {
    fn from(value: &Value) -> Self {
        value.to_json()
    }
}

impl From<Value> for serde_json::Value {
    fn from(value: Value) -> Self {
        value.to_json()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::value::{DateTime, Key, Value};

    #[test]
    fn round_trips_plain_json() {
        let document = json!({
            "_id": "a",
            "n": 1,
            "f": 1.5,
            "neg": -3,
            "big": 1e300,
            "tiny": 5e-324,
            "list": [null, true, false, "x", [1, 2], {"z": 1, "a": 2}],
            "empty": {},
        });
        assert_eq!(Value::from(&document).to_json(), document);
        assert_eq!(
            serde_json::Value::from(Value::from(document.clone())),
            document
        );
    }

    #[test]
    fn preserves_attribute_order() {
        let document = json!({"z": 1, "a": 2, "m": 3});
        let value = Value::from(document.clone());
        let keys: Vec<&str> = value
            .as_object()
            .map_or_else(Vec::new, |o| o.keys().map(Key::as_str).collect());
        assert_eq!(keys, ["z", "a", "m"]);
        assert_eq!(
            serde_json::to_string(&value.to_json()).ok(),
            serde_json::to_string(&document).ok()
        );
    }

    #[test]
    fn integral_numbers_serialize_as_integers() {
        assert_eq!(
            serde_json::to_string(&Value::Number(3.0).to_json())
                .ok()
                .as_deref(),
            Some("3")
        );
        assert_eq!(
            serde_json::to_string(&Value::Number(-0.0).to_json())
                .ok()
                .as_deref(),
            Some("0")
        );
        assert_eq!(
            serde_json::to_string(&Value::Number(0.5).to_json())
                .ok()
                .as_deref(),
            Some("0.5")
        );
        assert_eq!(Value::Number(1e20).to_json(), json!(1e20));
    }

    #[test]
    fn datetimes_and_paths_serialize_as_strings() {
        let instant = DateTime::parse("2020-01-01T13:00:00+01:00").map_or(Value::Null, Value::from);
        assert_eq!(instant.to_json(), json!("2020-01-01T12:00:00Z"));
        assert_eq!(Value::path("a.**").to_json(), json!("a.**"));
    }
}

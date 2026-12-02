//! `Value` into any serde serializer.

use serde::ser::{Serialize, SerializeMap, SerializeSeq, Serializer};

use crate::Value;
use crate::number::safe_integer;

/// Integral numbers within ±2^53 go out as integers, so any serializer
/// writes `3`, not `3.0`; other numbers as `f64`. With `serde_json`, wrap the
/// output in [`crate::JsFormatter`] to get `JSON.stringify` text for those
/// too (the default formatter writes `1e21` and `1e-6` where JavaScript
/// writes `1e+21` and `0.000001`). Non-finite numbers are `null`.
impl Serialize for Value {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Null => serializer.serialize_unit(),
            Self::Bool(b) => serializer.serialize_bool(*b),
            Self::Number(n) => serialize_number(*n, serializer),
            Self::String(text) => serializer.serialize_str(text),
            Self::Array(items) => {
                let mut seq = serializer.serialize_seq(Some(items.len()))?;
                for item in items {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            Self::Object(object) => {
                let mut map = serializer.serialize_map(Some(object.len()))?;
                for (key, value) in object.iter() {
                    map.serialize_entry(key.as_str(), value)?;
                }
                map.end()
            }
        }
    }
}

fn serialize_number<S: Serializer>(n: f64, serializer: S) -> Result<S::Ok, S::Error> {
    if !n.is_finite() {
        return serializer.serialize_unit();
    }
    match safe_integer(n) {
        Some(integer) => serializer.serialize_i64(integer),
        None => serializer.serialize_f64(n),
    }
}

//! Conversions from and to `serde_json::Value`, for crates that have not
//! moved to [`Value`] yet (feature `serde_json_convert`). Both are O(size)
//! deep copies; they leave the hot path once a crate has moved.

use super::parse::MAX_DEPTH;
use crate::number::safe_integer;
use crate::{Array, Error, Object, Str, Value};

impl TryFrom<&serde_json::Value> for Value {
    type Error = Error;

    /// Copies `json`. Fails if it nests deeper than [`MAX_DEPTH`] (a
    /// `serde_json::Value` built in code can) or holds a number that is not
    /// a finite double.
    fn try_from(json: &serde_json::Value) -> Result<Self, Error> {
        from_json(json, 0)
    }
}

/// `json` as a value; `depth` containers surround it.
fn from_json(json: &serde_json::Value, depth: usize) -> Result<Value, Error> {
    let nested = || {
        let depth = depth + 1;
        if depth > MAX_DEPTH {
            Err(Error::TooDeep { max: MAX_DEPTH })
        } else {
            Ok(depth)
        }
    };
    Ok(match json {
        serde_json::Value::Null => Value::Null,
        serde_json::Value::Bool(b) => Value::Bool(*b),
        serde_json::Value::Number(n) => match n.as_f64() {
            Some(n) if n.is_finite() => Value::Number(n),
            _ => {
                return Err(Error::Number {
                    text: n.to_string(),
                });
            }
        },
        serde_json::Value::String(text) => Value::String(Str::from(text.as_str())),
        serde_json::Value::Array(items) => {
            let depth = nested()?;
            let items: Result<Array, Error> =
                items.iter().map(|item| from_json(item, depth)).collect();
            Value::Array(items?)
        }
        serde_json::Value::Object(map) => {
            let depth = nested()?;
            let mut builder = Object::builder();
            for (key, value) in map {
                builder.insert(key.as_str(), from_json(value, depth)?);
            }
            Value::Object(builder.build())
        }
    })
}

impl From<&Value> for serde_json::Value {
    /// Copies `value`. Integral numbers within ±2^53 become integers (so
    /// `serde_json` writes `3`, not `3.0`); a non-finite number becomes
    /// `null`, as `JSON.stringify` writes it.
    fn from(value: &Value) -> Self {
        match value {
            Value::Null => Self::Null,
            Value::Bool(b) => Self::Bool(*b),
            Value::Number(n) => match safe_integer(*n) {
                Some(integer) => Self::Number(integer.into()),
                None => serde_json::Number::from_f64(*n).map_or(Self::Null, Self::Number),
            },
            Value::String(text) => Self::String(text.to_string()),
            Value::Array(items) => Self::Array(items.iter().map(Self::from).collect()),
            Value::Object(object) => Self::Object(
                object
                    .iter()
                    .map(|(key, value)| (key.to_string(), Self::from(value)))
                    .collect(),
            ),
        }
    }
}

//! The one conversion of a stored document ([`liberty_value::Value`]) to
//! the engine's [`Value`]: read grants, write grants, mutation selections
//! and the change log's bodies all convert through it. Direct, O(size),
//! with no JSON text or `serde_json` tree between (plan A7,
//! `groq/two-value-models`, removes the conversion itself).

use std::sync::Arc;

use liberty_value::Value as Stored;

use super::Value;
use super::json::object_of;

impl From<&Stored> for Value {
    fn from(stored: &Stored) -> Self {
        match stored {
            Stored::Null => Self::Null,
            Stored::Bool(b) => Self::Bool(*b),
            // `+ 0.0` makes −0 a 0, as a stored value's JSON text writes it
            // (`liberty_value` writes integral numbers as integers).
            Stored::Number(n) => Self::number(*n + 0.0),
            Stored::String(text) => Self::String(Arc::from(text.as_str())),
            Stored::Array(items) => Self::Array(items.iter().map(Self::from).collect()),
            Stored::Object(attributes) => object_of(
                attributes
                    .iter()
                    .map(|(name, value)| (name.as_str(), value)),
                Self::from,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Stored, Value};

    /// The direct conversion gives what the JSON detour it replaces gave.
    #[test]
    fn matches_the_json_text_of_the_stored_value() {
        let text = r#"{"_id":"a","n":[1,-0,1.5,9007199254740993,1e300],"s":"é\"x","o":{"b":null,"a":true},"e":[],"z":{}}"#;
        let stored: Stored = text.parse().unwrap();
        let direct = Value::from(&stored);
        let json = stored.to_json_string();
        let detour = Value::from(serde_json::from_str::<serde_json::Value>(&json).unwrap());
        assert_eq!(direct, detour);
        assert_eq!(direct.to_json().to_string(), detour.to_json().to_string());
    }
}

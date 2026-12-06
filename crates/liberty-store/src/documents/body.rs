//! The one type document bodies cross the store boundary in.
//!
//! A body is the exact JSON text of a stored document: what was written is
//! what is read, byte for byte (key order included), and `/data/doc` can
//! send it without parsing. Every store API takes and returns bodies as
//! [`DocumentBody`], so moving to the shared `liberty-value` type later
//! changes this file and its callers' conversions, nothing in SQL. There is
//! deliberately no `serde_json::Value` conversion: readers parse the text
//! straight into their own value type (R2: the GROQ value).

use std::fmt;

use serde_json::value::RawValue;

use crate::error::StoreError;

/// The JSON text of one document (always a valid JSON value; the store
/// checks that it is an object with string system fields when writing).
#[derive(Clone)]
pub struct DocumentBody(Box<RawValue>);

/// Bodies are equal when their text is (byte equality, not JSON equality).
impl PartialEq for DocumentBody {
    fn eq(&self, other: &Self) -> bool {
        self.as_json() == other.as_json()
    }
}

impl Eq for DocumentBody {}

impl DocumentBody {
    /// Wraps JSON text after checking that it parses. The text is kept as
    /// given (no re-serialisation).
    pub fn from_json(text: String) -> Result<Self, StoreError> {
        RawValue::from_string(text)
            .map(Self)
            .map_err(|error| StoreError::InvalidDocument {
                id: String::new(),
                reason: format!("not valid JSON: {error}"),
            })
    }

    /// Wraps an already checked raw value.
    pub(crate) fn from_raw(raw: Box<RawValue>) -> Self {
        Self(raw)
    }

    /// The JSON text.
    pub fn as_json(&self) -> &str {
        self.0.get()
    }

    /// The JSON text as a serde raw value, for responses that embed it.
    pub fn as_raw(&self) -> &RawValue {
        &self.0
    }
}

impl fmt::Debug for DocumentBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("DocumentBody")
            .field(&self.as_json())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::DocumentBody;

    #[test]
    fn keeps_the_text_as_given() {
        let text = r#"{"z":1, "a":{"y":2,"b":3}}"#;
        let body = DocumentBody::from_json(text.to_owned()).unwrap();
        assert_eq!(body.as_json(), text);
        assert_eq!(body.as_raw().get(), text);
    }

    #[test]
    fn rejects_invalid_json() {
        assert!(DocumentBody::from_json("{".to_owned()).is_err());
    }
}

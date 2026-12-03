//! `[{key, value}]` of `/users/me/keyvalue`:
//! the GET answer, the PUT body and the PUT echo.

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// One setting. `value` is the JSON as stored (`null` when not set on a
/// GET).
#[derive(Debug, Serialize, Deserialize)]
pub struct KeyValuePair {
    /// The key.
    pub key: String,
    /// The value; `None` serializes as `null`.
    pub value: Option<Box<RawValue>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_pass_through_as_written() {
        let body = r#"[{"key":"a","value":{"z":1,"a":2}},{"key":"b","value":null}]"#;
        let pairs: Vec<KeyValuePair> = serde_json::from_str(body).unwrap();
        assert_eq!(pairs[0].value.as_ref().unwrap().get(), r#"{"z":1,"a":2}"#);
        assert!(pairs[1].value.is_none());
        assert_eq!(serde_json::to_string(&pairs).unwrap(), body);
    }
}

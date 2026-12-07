//! The typed JSON boundary for project role grants.

use serde::{Deserialize, Serialize};

use crate::error::StoreError;

/// One decoded grant rule from `public.roles.grants` (`{filter, permissions}`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StoredGrant {
    /// GROQ boolean filter expression (e.g. `_id in path("**")`).
    pub filter: String,
    /// Permission names (e.g. `"read"`, `"create"`, `"update"`, `"history"`, `"editHistory"`).
    pub permissions: Vec<String>,
}

/// Decodes a JSON array of [`StoredGrant`] rows from `column`, rejecting any
/// malformed JSON or unknown field as [`StoreError::InvalidStoredValue`].
pub fn decode_stored_grants(
    column: &'static str,
    raw: &str,
) -> Result<Vec<StoredGrant>, StoreError> {
    serde_json::from_str(raw).map_err(|error| StoreError::InvalidStoredValue {
        column,
        value: raw.to_owned(),
        reason: error.to_string(),
    })
}

/// Encodes `grants` into canonical JSON text for `public.roles.grants`.
pub fn encode_stored_grants(grants: &[StoredGrant]) -> Result<String, StoreError> {
    serde_json::to_string(grants).map_err(|error| StoreError::InvalidStoredValue {
        column: "roles.grants",
        value: format!("{grants:?}"),
        reason: error.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::{StoredGrant, decode_stored_grants, encode_stored_grants};
    use crate::error::StoreError;

    #[test]
    fn stored_grants_round_trip_and_reject_malformed_json() {
        let grants = vec![StoredGrant {
            filter: r#"_id in path("**")"#.to_owned(),
            permissions: vec!["read".to_owned(), "editHistory".to_owned()],
        }];
        let json = encode_stored_grants(&grants).unwrap();
        assert_eq!(decode_stored_grants("roles.grants", &json).unwrap(), grants);

        for bad in [
            "{}",
            r#"[{"filter":"true"}]"#,
            r#"[{"filter":"true","permissions":[],"extra":1}]"#,
            "not json",
        ] {
            assert!(
                matches!(
                    decode_stored_grants("roles.grants", bad),
                    Err(StoreError::InvalidStoredValue {
                        column: "roles.grants",
                        ..
                    })
                ),
                "{bad}"
            );
        }
    }
}

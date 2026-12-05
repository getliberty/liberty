//! Exact-match conditions of a `system.variant` definition (`ACTIONS.md`:
//! keys `[a-z][a-z0-9_-]{0,63}`, no `_`/`$` prefix, non-empty string values).

use std::collections::BTreeMap;

use liberty_value::{Object, Value};

use super::error::VariantError;

/// Maximum length of a condition key in bytes (`[a-z][a-z0-9_-]{0,63}`).
const MAX_KEY_LEN: usize = 64;

/// Exact-match condition map carried by a content variant definition.
///
/// Validated at construction (parse, don't validate): every inhabited
/// [`Conditions`] value satisfies the `ACTIONS.md` key grammar and non-empty
/// value rule.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conditions {
    entries: BTreeMap<String, String>,
}

impl Conditions {
    /// An empty condition map (accepted by Sanity; inert for matching).
    pub fn empty() -> Self {
        Self {
            entries: BTreeMap::new(),
        }
    }

    /// Validates `entries` against `ACTIONS.md` and constructs a [`Conditions`].
    ///
    /// - Keys must match `^[a-z][a-z0-9_-]{0,63}$` (which also rejects `_` and
    ///   `$` reserved prefixes).
    /// - Values must be non-empty UTF-8 strings.
    ///
    /// Cost: O(total bytes of all keys and values), single pass.
    pub fn try_from_map(entries: BTreeMap<String, String>) -> Result<Self, VariantError> {
        for (key, value) in &entries {
            validate_condition_entry(key, value)?;
        }
        Ok(Self { entries })
    }

    /// The condition entries as a sorted map.
    pub fn as_map(&self) -> &BTreeMap<String, String> {
        &self.entries
    }

    /// Whether no condition entries are present.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Encodes these conditions as a JSON object in deterministic key order.
    ///
    /// Cost: O(|entries|).
    pub(crate) fn to_value(&self) -> Value {
        let mut object = Object::builder();
        for (key, value) in &self.entries {
            object.insert(key.as_str(), Value::from(value.as_str()));
        }
        Value::Object(object.build())
    }

    /// Validates a JSON `conditions` value in place without allocating a map
    /// (used after patching a variant definition).
    ///
    /// Cost: O(total bytes of all keys and values), zero allocations on success.
    pub(crate) fn validate_value(value: &Value) -> Result<(), VariantError> {
        let Some(object) = value.as_object() else {
            return Err(VariantError::InvalidDefinitionField {
                field: "conditions",
                reason: "must be an object",
            });
        };
        for (key, val) in object.iter() {
            validate_condition_key(key.as_str())?;
            let Some(text) = val.as_str() else {
                return Err(VariantError::InvalidDefinitionField {
                    field: "conditions",
                    reason: "values must be non-empty strings",
                });
            };
            validate_condition_value(key.as_str(), text)?;
        }
        Ok(())
    }
}

impl TryFrom<BTreeMap<String, String>> for Conditions {
    type Error = VariantError;

    fn try_from(entries: BTreeMap<String, String>) -> Result<Self, Self::Error> {
        Self::try_from_map(entries)
    }
}

/// Validates a single condition `(key, value)` pair against `ACTIONS.md`.
///
/// Cost: O(|key|).
pub(crate) fn validate_condition_entry(key: &str, value: &str) -> Result<(), VariantError> {
    validate_condition_key(key)?;
    validate_condition_value(key, value)
}

fn validate_condition_key(key: &str) -> Result<(), VariantError> {
    if is_valid_condition_key(key) {
        Ok(())
    } else {
        Err(VariantError::InvalidConditionKey {
            key: key.to_owned(),
        })
    }
}

fn validate_condition_value(key: &str, value: &str) -> Result<(), VariantError> {
    if value.is_empty() {
        Err(VariantError::EmptyConditionValue {
            key: key.to_owned(),
        })
    } else {
        Ok(())
    }
}

/// Returns `true` iff `key` matches `^[a-z][a-z0-9_-]{0,63}$`.
///
/// Starting with `[a-z]` guarantees keys with reserved prefixes `_` or `$`,
/// uppercase letters, digits, hyphens, and empty strings are all rejected.
/// Cost: O(|key|).
pub(crate) fn is_valid_condition_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    let Some((&first, rest)) = bytes.split_first() else {
        return false;
    };
    if bytes.len() > MAX_KEY_LEN || !first.is_ascii_lowercase() {
        return false;
    }
    rest.iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_key_boundaries() {
        assert!(is_valid_condition_key("a"));
        assert!(is_valid_condition_key(&format!("a{}", "z".repeat(63))));
        assert!(!is_valid_condition_key(&format!("a{}", "z".repeat(64))));
        assert!(!is_valid_condition_key("_a"));
        assert!(!is_valid_condition_key("$a"));
        assert!(!is_valid_condition_key("A"));
        assert!(!is_valid_condition_key(""));
    }
}

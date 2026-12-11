//! Validation of per-user settings (`/users/me/keyvalue` and the project
//! preferences API): one implementation of the key, value and count
//! rules, bounded by [`SettingsLimits`] (`liberty-core`'s one home for
//! limits). Every refusal is 400 `validationError` naming the rule.

use liberty_core::{Limits, SettingsLimits};
use serde_json::value::RawValue;

use crate::error::{ApiError, BadRequestKind};

/// The settings limits in force (Liberty's defaults; no server
/// override exists yet).
pub(crate) const SETTINGS: SettingsLimits = Limits::DEFAULT.settings;

/// `keys` (one request's keys) as distinct valid keys, in first occurrence
/// order: a repeated key counts once (two values for one key in a write
/// are refused by the store's `SettingEntries`). Reads at most
/// `max_keys + 1` distinct keys before refusing, so an oversized request
/// costs no more than the limit. O(n log n).
pub(crate) fn distinct_keys<K: AsRef<str>>(
    keys: impl IntoIterator<Item = K>,
) -> Result<Vec<String>, ApiError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut distinct = Vec::new();
    for key in keys {
        let key = key.as_ref();
        check_key(key)?;
        if seen.contains(key) {
            continue;
        }
        if distinct.len() == SETTINGS.max_keys {
            return Err(key_count(distinct.len() + 1));
        }
        seen.insert(key.to_owned());
        distinct.push(key.to_owned());
    }
    check_count(distinct.len())?;
    Ok(distinct)
}

/// One key: 1 to `max_key_bytes` bytes, no control characters (Postgres
/// `text` refuses NUL, and none belongs in a key).
pub(crate) fn check_key(key: &str) -> Result<(), ApiError> {
    if key.is_empty() || key.len() > SETTINGS.max_key_bytes {
        return Err(validation(format!(
            "a settings key has 1 to {} bytes, got {}",
            SETTINGS.max_key_bytes,
            key.len()
        )));
    }
    if key.chars().any(char::is_control) {
        return Err(validation(format!(
            "settings key {key:?} contains a control character"
        )));
    }
    Ok(())
}

/// How many keys (or changes) one request names: 1 to `max_keys`.
pub(crate) fn check_count(count: usize) -> Result<(), ApiError> {
    if count == 0 || count > SETTINGS.max_keys {
        return Err(key_count(count));
    }
    Ok(())
}

/// The refusal of `count` keys (`count` may be the first one too many).
fn key_count(count: usize) -> ApiError {
    validation(format!(
        "a request names 1 to {} settings keys, got {}{count}",
        SETTINGS.max_keys,
        if count > SETTINGS.max_keys {
            "at least "
        } else {
            ""
        },
    ))
}

/// One value: at most `max_value_bytes` bytes of JSON text.
pub(crate) fn check_value(key: &str, value: &RawValue) -> Result<(), ApiError> {
    let size = value.get().len();
    if size > SETTINGS.max_value_bytes {
        return Err(validation(format!(
            "the value of {key:?} is {size} bytes; a setting holds at most {}",
            SETTINGS.max_value_bytes
        )));
    }
    Ok(())
}

/// A 400 `validationError` with `description`.
pub(crate) fn validation(description: String) -> ApiError {
    ApiError::BadRequest {
        kind: BadRequestKind::Validation,
        description,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_bounded_distinct_and_printable() {
        assert_eq!(
            distinct_keys(["a", "b", "a"]),
            Ok(vec!["a".into(), "b".into()])
        );
        for bad in ["", "a\u{0}b", "tab\there", &"k".repeat(257)] {
            assert!(check_key(bad).is_err(), "{bad:?}");
        }
        assert!(distinct_keys(std::iter::empty::<&str>()).is_err());
        let many: Vec<String> = (0..=SETTINGS.max_keys).map(|i| i.to_string()).collect();
        assert!(distinct_keys(many.iter().map(String::as_str)).is_err());
        // Stops at the first key past the limit, however many follow.
        let endless = (0..).map(|i: u64| i.to_string());
        assert!(distinct_keys(endless).is_err());
    }

    #[test]
    fn values_are_bounded() {
        let big = serde_json::value::to_raw_value(&"x".repeat(SETTINGS.max_value_bytes)).unwrap();
        assert!(check_value("k", &big).is_err());
        let small = serde_json::value::to_raw_value(&"x").unwrap();
        assert_eq!(check_value("k", &small), Ok(()));
    }
}

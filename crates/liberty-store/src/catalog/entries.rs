//! [`SettingEntries`]: the values one settings write stores, one per key.
//!
//! The one home of the repeated-key policy of settings writes
//! (`/users/me/keyvalue`, project preferences): two values for one key in
//! one write are refused. One upsert cannot touch a row twice, and neither
//! the store nor Sanity's documentation says which value would win.

use std::collections::HashSet;

use serde_json::value::RawValue;

/// Settings to write: keys distinct, in request order. Built only by
/// [`SettingEntries::new`], so a write never sees a repeated key.
#[derive(Debug, Clone)]
pub struct SettingEntries(Vec<(String, Box<RawValue>)>);

/// A key that appears more than once in one write.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("settings key {0:?} appears more than once in one write")]
pub struct RepeatedSettingKey(pub String);

impl SettingEntries {
    /// `entries` as a write, refusing the first repeated key. O(n).
    pub fn new(entries: Vec<(String, Box<RawValue>)>) -> Result<Self, RepeatedSettingKey> {
        let mut seen: HashSet<&str> = HashSet::with_capacity(entries.len());
        if let Some((key, _)) = entries.iter().find(|(key, _)| !seen.insert(key.as_str())) {
            return Err(RepeatedSettingKey(key.clone()));
        }
        Ok(Self(entries))
    }

    /// One entry (trivially distinct).
    pub fn one(key: String, value: Box<RawValue>) -> Self {
        Self(vec![(key, value)])
    }

    /// The entries, in request order.
    pub fn as_slice(&self) -> &[(String, Box<RawValue>)] {
        &self.0
    }

    /// The entries, in request order.
    pub fn into_vec(self) -> Vec<(String, Box<RawValue>)> {
        self.0
    }

    /// Keys and value texts as two parallel arrays (the `unnest` binds).
    pub(crate) fn binds(&self) -> (Vec<&str>, Vec<&str>) {
        self.0
            .iter()
            .map(|(key, value)| (key.as_str(), value.get()))
            .unzip()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::value::RawValue;

    use super::{RepeatedSettingKey, SettingEntries};

    fn raw(text: &str) -> Box<RawValue> {
        RawValue::from_string(text.to_owned()).unwrap()
    }

    #[test]
    fn a_repeated_key_is_refused_and_distinct_keys_keep_their_order() {
        let repeated = vec![
            ("a".to_owned(), raw("1")),
            ("b".to_owned(), raw("2")),
            ("a".to_owned(), raw("3")),
        ];
        assert_eq!(
            SettingEntries::new(repeated).unwrap_err(),
            RepeatedSettingKey("a".to_owned())
        );
        let distinct =
            SettingEntries::new(vec![("b".to_owned(), raw("1")), ("a".to_owned(), raw("2"))])
                .unwrap();
        assert_eq!(distinct.binds(), (vec!["b", "a"], vec!["1", "2"]));
    }
}

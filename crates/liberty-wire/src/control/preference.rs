//! The preferences API of `@sanity/sdk` (apiVersion `2026-11-07`, read from
//! `@sanity/sdk@3.17.0` `src/preferences/preferences.ts`):
//! `GET|PUT|PATCH|DELETE /projects/{id}/users/me/preferences[/{key}]`.

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

/// Where a preference's value comes from (`activeLevel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreferenceLevel {
    /// Nobody set a value: the client shows the key's default.
    #[serde(rename = "default")]
    Default,
    /// The user's own value in the project.
    #[serde(rename = "user@project")]
    UserAtProject,
}

/// One preference as the API answers it.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preference {
    /// The key.
    pub key: String,
    /// The value in effect; `null` with [`PreferenceLevel::Default`].
    pub active_value: Option<Box<RawValue>>,
    /// Where the value comes from.
    pub active_level: PreferenceLevel,
    /// Whether the caller may change the value.
    pub can_edit: bool,
}

impl Preference {
    /// Whether the caller may change a preference: always, since a
    /// preference is the caller's own.
    const CAN_EDIT: bool = true;

    /// `key`'s preference as a read answers it: the caller's stored `value`
    /// at [`PreferenceLevel::UserAtProject`], or the key's default when
    /// nothing is stored. The one home of that rule; [`StoredPreference`]
    /// answers the same fields for the value it stored.
    pub fn of_stored(key: String, value: Option<Box<RawValue>>) -> Self {
        Self {
            key,
            active_level: PreferenceLevel::of_stored(value.is_some()),
            active_value: value,
            can_edit: Self::CAN_EDIT,
        }
    }
}

impl PreferenceLevel {
    /// The level of a key with (`true`) or without a stored value.
    fn of_stored(stored: bool) -> Self {
        if stored {
            Self::UserAtProject
        } else {
            Self::Default
        }
    }
}

/// The answer to `PUT …/preferences/{key}`: the stored `value` next to the
/// preference as a read answers it ([`Preference::of_stored`]).
/// `@sanity/sdk` caches the read fields; the pinned Studio e2e spec
/// `documentTypeListContextMenu.spec.ts` asserts the write's response body
/// `toMatchObject({key, value})` (its helper `isPreferenceWrite` only picks
/// the request by method and path), so the reference answers both.
#[derive(Debug)]
pub struct StoredPreference {
    /// The key.
    pub key: String,
    /// The value written.
    pub value: Box<RawValue>,
}

impl Serialize for StoredPreference {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        /// The wire shape, borrowed: `value` appears twice without a copy.
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Echo<'a> {
            key: &'a str,
            value: &'a RawValue,
            active_value: &'a RawValue,
            active_level: PreferenceLevel,
            can_edit: bool,
        }
        Echo {
            key: &self.key,
            value: &self.value,
            active_value: &self.value,
            active_level: PreferenceLevel::of_stored(true),
            can_edit: Preference::CAN_EDIT,
        }
        .serialize(serializer)
    }
}

/// `GET …/preferences?keys=…` and the `PATCH` answer: one preference per
/// requested key or per change.
#[derive(Debug, Serialize, Deserialize)]
pub struct PreferenceList {
    /// The preferences.
    pub data: Vec<Preference>,
}

/// The body of `PUT …/preferences/{key}`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetPreference {
    /// The new value.
    pub value: Box<RawValue>,
}

/// The body of `PATCH …/preferences`: changes to list-valued keys.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListChanges {
    /// The changes, applied in order.
    pub data: Vec<ListChange>,
}

/// One change to a list-valued key: remove items by `ref`, then add items
/// (an item whose `ref` is already in the list replaces it in place; new
/// items go to the start or the end).
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListChange {
    /// The key.
    pub key: String,
    /// The items to add or update.
    #[serde(default)]
    pub add: Vec<ListItem>,
    /// Where new items go; required with `add`.
    #[serde(default)]
    pub at: Option<ListEnd>,
    /// The `ref`s of the items to remove.
    #[serde(default)]
    pub remove: Vec<String>,
}

/// An item of a list-valued preference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListItem {
    /// Tells items apart.
    #[serde(rename = "ref")]
    pub item_ref: String,
    /// The item's payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

/// Where new list items go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ListEnd {
    /// Before the existing items.
    Start,
    /// After the existing items.
    End,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn preference_uses_the_sdk_field_names() {
        let preference = Preference {
            key: "k".into(),
            active_value: None,
            active_level: PreferenceLevel::Default,
            can_edit: true,
        };
        assert_eq!(
            serde_json::to_value(&preference).unwrap(),
            json!({"key": "k", "activeValue": null, "activeLevel": "default", "canEdit": true})
        );
        let level = serde_json::to_value(PreferenceLevel::UserAtProject).unwrap();
        assert_eq!(level, json!("user@project"));
    }

    #[test]
    fn stored_preference_echoes_value_and_the_read_fields() {
        let stored = StoredPreference {
            key: "k".into(),
            value: serde_json::value::to_raw_value(&json!("detail")).unwrap(),
        };
        assert_eq!(
            serde_json::to_value(&stored).unwrap(),
            json!({
                "key": "k",
                "value": "detail",
                "activeValue": "detail",
                "activeLevel": "user@project",
                "canEdit": true
            })
        );
    }

    #[test]
    fn list_changes_parse_the_sdk_batch() {
        let changes: ListChanges = serde_json::from_value(json!({"data": [
            {"key": "k", "remove": ["a"]},
            {"key": "k", "add": [{"ref": "b", "data": {"x": 1}}], "at": "start"}
        ]}))
        .unwrap();
        assert_eq!(changes.data[0].remove, ["a"]);
        assert_eq!(changes.data[1].at, Some(ListEnd::Start));
        assert_eq!(changes.data[1].add[0].item_ref, "b");
    }
}

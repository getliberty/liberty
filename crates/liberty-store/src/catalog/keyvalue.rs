//! Per-user key-value settings (`/users/me/keyvalue`). Values are JSON
//! text (`json` column), returned exactly as stored. Each call is one
//! statement over arrays (no per-key round trips).

use serde_json::value::RawValue;

use super::{Catalog, SettingEntries};
use crate::error::StoreError;

/// The key-value store of [`Catalog::keyvalue`].
#[derive(Debug, Clone, Copy)]
pub struct KeyValue<'c> {
    catalog: &'c Catalog,
}

/// One setting: its key and value (`None` = not set, `null` on the wire).
#[derive(Debug, Clone)]
pub struct KeyValueEntry {
    /// The key.
    pub key: String,
    /// The JSON value, if set.
    pub value: Option<Box<RawValue>>,
}

/// Entries are equal when key and value text are.
impl PartialEq for KeyValueEntry {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
            && self.value.as_ref().map(|v| v.get()) == other.value.as_ref().map(|v| v.get())
    }
}

impl Eq for KeyValueEntry {}

impl Catalog {
    /// The per-user key-value settings.
    pub fn keyvalue(&self) -> KeyValue<'_> {
        KeyValue { catalog: self }
    }
}

impl KeyValue<'_> {
    /// `user`'s values for `keys`, in request order (missing → `None`).
    pub async fn get(&self, user: &str, keys: &[String]) -> Result<Vec<KeyValueEntry>, StoreError> {
        sqlx::query!(
            r#"SELECT k.key AS "key!", kv.value::text AS value
               FROM unnest($2::text[]) WITH ORDINALITY AS k(key, ord)
               LEFT JOIN user_keyvalue kv ON kv.user_id = $1 AND kv.key = k.key
               ORDER BY k.ord"#,
            user,
            keys,
        )
        .fetch_all(&self.catalog.pool)
        .await?
        .into_iter()
        .map(|row| {
            Ok(KeyValueEntry {
                value: row.value.map(stored_json).transpose()?,
                key: row.key,
            })
        })
        .collect()
    }

    /// Upserts `entries` for `user` and returns them in request order (the
    /// PUT echo).
    pub async fn put(
        &self,
        user: &str,
        entries: SettingEntries,
    ) -> Result<Vec<KeyValueEntry>, StoreError> {
        let (keys, values) = entries.binds();
        sqlx::query!(
            "INSERT INTO user_keyvalue (user_id, key, value)
             SELECT $1, e.key, e.value::json FROM unnest($2::text[], $3::text[]) AS e(key, value)
             ON CONFLICT (user_id, key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
            user,
            &keys as &[&str],
            &values as &[&str],
        )
        .execute(&self.catalog.pool)
        .await?;
        Ok(entries
            .into_vec()
            .into_iter()
            .map(|(key, value)| KeyValueEntry {
                key,
                value: Some(value),
            })
            .collect())
    }
}

/// Stored `json` text as a raw value (it parsed when it was written).
fn stored_json(text: String) -> Result<Box<RawValue>, StoreError> {
    RawValue::from_string(text.clone()).map_err(|error| StoreError::InvalidStoredValue {
        column: "user_keyvalue.value",
        value: text,
        reason: error.to_string(),
    })
}

//! Per-user, per-project preferences (`/projects/<id>/users/me/preferences`).
//! Values are JSON text, returned exactly as stored; a missing row is the
//! key's default (the client knows defaults, the server does not).

use std::collections::BTreeMap;

use liberty_core::ProjectId;
use serde_json::value::RawValue;
use sqlx::Acquire as _;
use sqlx::types::Json;

use super::keyvalue::KeyValueEntry;
use super::{Catalog, SettingEntries};
use crate::error::StoreError;
use crate::sqlstate::is_foreign_key_violation;

/// The preferences of [`Catalog::preferences`].
#[derive(Debug, Clone, Copy)]
pub struct Preferences<'c> {
    catalog: &'c Catalog,
}

/// Whose preferences: one user in one project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreferenceOwner<'a> {
    /// The user id.
    pub user: &'a str,
    /// The project.
    pub project: &'a ProjectId,
}

/// The stored values of some keys (`None` = not set).
pub type StoredPreferences = BTreeMap<String, Option<Box<RawValue>>>;

impl Catalog {
    /// Per-user, per-project preferences.
    pub fn preferences(&self) -> Preferences<'_> {
        Preferences { catalog: self }
    }
}

impl Preferences<'_> {
    /// `owner`'s values for `keys` (at least one), in request order
    /// (missing → `None`); [`StoreError::ProjectNotFound`] when the project
    /// does not exist. One statement.
    pub async fn get(
        &self,
        owner: PreferenceOwner<'_>,
        keys: &[String],
    ) -> Result<Vec<KeyValueEntry>, StoreError> {
        // Joined to the project row, so a missing project yields no rows.
        let rows = sqlx::query!(
            r#"SELECT k.key AS "key!", p.value AS "value: Json<Box<RawValue>>"
               FROM projects pr
               CROSS JOIN unnest($3::text[]) WITH ORDINALITY AS k (key, ord)
               LEFT JOIN user_preferences p
                 ON p.user_id = $1 AND p.project_id = pr.project_id
                 AND p.key = k.key COLLATE "C"
               WHERE pr.project_id = $2
               ORDER BY k.ord"#,
            owner.user,
            owner.project.as_str(),
            keys,
        )
        .fetch_all(&self.catalog.pool)
        .await?;
        if rows.is_empty() && !keys.is_empty() {
            return Err(StoreError::ProjectNotFound);
        }
        Ok(rows
            .into_iter()
            .map(|row| KeyValueEntry {
                key: row.key,
                value: row.value.map(|Json(value)| value),
            })
            .collect())
    }

    /// Stores `entries` as `owner`'s values;
    /// [`StoreError::ProjectNotFound`] when the project does not exist.
    pub async fn put(
        &self,
        owner: PreferenceOwner<'_>,
        entries: &SettingEntries,
    ) -> Result<(), StoreError> {
        put(&self.catalog.pool, owner, entries).await
    }

    /// Removes `owner`'s value for `key` (nothing to remove is not an
    /// error): the key's default applies again. [`StoreError::ProjectNotFound`]
    /// when the project does not exist. One statement.
    pub async fn reset(&self, owner: PreferenceOwner<'_>, key: &str) -> Result<(), StoreError> {
        let project_exists = sqlx::query_scalar!(
            r#"WITH removed AS (
                 DELETE FROM user_preferences
                 WHERE user_id = $1 AND project_id = $2 AND key = $3
               )
               SELECT EXISTS (SELECT 1 FROM projects WHERE project_id = $2) AS "exists!""#,
            owner.user,
            owner.project.as_str(),
            key,
        )
        .fetch_one(&self.catalog.pool)
        .await?;
        if project_exists {
            Ok(())
        } else {
            Err(StoreError::ProjectNotFound)
        }
    }

    /// Reads `owner`'s values for `keys` with their rows locked, lets
    /// `change` compute the new values, and stores them, in one
    /// transaction: concurrent changes to the same keys apply one after
    /// the other. A key that has no row yet is not locked, so two first
    /// writes race and the last one wins (one user's own settings).
    /// Returns what was written; `change`'s error aborts the transaction
    /// and is returned as the inner `Err`.
    pub async fn update<E>(
        &self,
        owner: PreferenceOwner<'_>,
        keys: &[String],
        change: impl FnOnce(StoredPreferences) -> Result<SettingEntries, E>,
    ) -> Result<Result<SettingEntries, E>, StoreError> {
        let mut conn = self.catalog.pool.acquire().await?;
        let mut tx = conn.begin().await?;
        let rows = sqlx::query!(
            r#"SELECT key AS "key!", value AS "value!: Json<Box<RawValue>>"
               FROM user_preferences
               WHERE user_id = $1 AND project_id = $2 AND key = ANY($3)
               FOR UPDATE"#,
            owner.user,
            owner.project.as_str(),
            keys,
        )
        .fetch_all(&mut *tx)
        .await?;
        let mut stored: StoredPreferences = keys.iter().map(|key| (key.clone(), None)).collect();
        stored.extend(rows.into_iter().map(|row| (row.key, Some(row.value.0))));
        let entries = match change(stored) {
            Ok(entries) => entries,
            Err(error) => {
                tx.rollback().await?;
                return Ok(Err(error));
            }
        };
        put(&mut *tx, owner, &entries).await?;
        tx.commit().await?;
        Ok(Ok(entries))
    }
}

/// The one upsert of preference values.
async fn put<'e>(
    executor: impl sqlx::PgExecutor<'e>,
    owner: PreferenceOwner<'_>,
    entries: &SettingEntries,
) -> Result<(), StoreError> {
    let (keys, values) = entries.binds();
    let result = sqlx::query!(
        r#"INSERT INTO user_preferences (user_id, project_id, key, value)
           SELECT $1, $2, entry.key, entry.value::json
           FROM unnest($3::text[], $4::text[]) AS entry (key, value)
           ON CONFLICT (user_id, project_id, key)
           DO UPDATE SET value = EXCLUDED.value, updated_at = now()"#,
        owner.user,
        owner.project.as_str(),
        &keys as &[&str],
        &values as &[&str],
    )
    .execute(executor)
    .await;
    match result {
        Ok(_) => Ok(()),
        Err(error) if is_foreign_key_violation(&error) => Err(StoreError::ProjectNotFound),
        Err(error) => Err(error.into()),
    }
}

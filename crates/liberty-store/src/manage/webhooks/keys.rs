//! The key-encryption key registry (`key_registry`, migration
//! `0118_key_registry.sql`): which key seals new values (`active`), which
//! still open old ones (`retiring`), which are done (`retired`), and how many
//! sealed values each one holds. The key material is never here: it lives in
//! the operator's key file. Registry statements run only for an instance
//! scope (`key.*` needs an instance administrator); a tenant scope reads and
//! changes nothing.
//!
//! Rotation and retirement take `key_registry` in `SHARE ROW EXCLUSIVE` mode
//! first, so they serialize with each other and never with the foreign-key
//! checks of concurrent seals (which only take `ROW SHARE`).
//! - `register`: the first active key (`key.init`, and start-up).
//! - `rewrap`: the re-wrap job's batch (rows under retiring keys).
//!
//! Human review: secrets, concurrency.

mod register;
mod rewrap;

pub use register::KeyRegistration;
pub use rewrap::{RewrapKeys, SealedRow};

use liberty_core::{KeyId, Timestamp};
use sqlx::{Connection as _, PgConnection};

use crate::access::timestamp;
use crate::catalog::decode;
use crate::error::StoreError;
use crate::manage::savepoint::{Refusal, settle};
use crate::manage::scope::{ManageCatalog, TenantScope};

/// A registered key's state (`key_registry.state`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KeyState {
    /// Seals every new value; exactly one key at a time.
    Active,
    /// Opens what it sealed; the re-wrap job moves those values away.
    Retiring,
    /// Seals and opens nothing; may leave the key file.
    Retired,
}

column_text!(
    KeyState,
    "key_registry.state",
    Active = "active",
    Retiring = "retiring",
    Retired = "retired"
);

/// One registered key and how many stored values it seals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyRecord {
    /// The key's id (as in the key file).
    pub key_id: KeyId,
    /// Its state.
    pub state: KeyState,
    /// When it was registered.
    pub created_at: Timestamp,
    /// When its state last changed.
    pub state_changed_at: Timestamp,
    /// Stored values sealed with it (webhook secrets and header blocks).
    pub sealed_values: u64,
}

/// What [`ManageCatalog::rotate_key`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRotation {
    /// The key is now active; the previous active key (if any) retiring.
    Rotated {
        /// The key that was active before.
        previous: Option<KeyId>,
    },
    /// The key was active already; nothing changed.
    AlreadyActive,
    /// The key is retired and can never seal again; nothing changed.
    Retired,
}

/// What [`ManageCatalog::retire_key`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRetirement {
    /// The key is retired now.
    Retired,
    /// No registered key has that id.
    Unknown,
    /// The key is the active one: rotate first.
    Active,
    /// The key was retired already.
    AlreadyRetired,
    /// Stored values are still sealed with it: re-wrap them first.
    InUse {
        /// How many.
        sealed_values: u64,
    },
}

impl ManageCatalog {
    /// Every registered key, oldest first, with its sealed-value count (one
    /// key when `only` names it); empty for a tenant scope. O(keys · log
    /// hooks): the counts use the partial key-id indexes.
    pub async fn key_records(
        conn: &mut PgConnection,
        scope: &TenantScope,
        only: Option<&KeyId>,
    ) -> Result<Vec<KeyRecord>, StoreError> {
        let rows = sqlx::query!(
            r#"SELECT r.key_id, r.state, r.created_at, r.state_changed_at,
                      (SELECT count(*) FROM public.webhooks w WHERE w.secret_key_id = r.key_id)
                      + (SELECT count(*) FROM public.webhooks w WHERE w.headers_key_id = r.key_id)
                        AS "sealed_values!"
               FROM public.key_registry r
               WHERE $1::boolean AND ($2::text IS NULL OR r.key_id = $2)
               ORDER BY r.created_at, r.key_id"#,
            scope.is_instance(),
            only.map(KeyId::as_str),
        )
        .fetch_all(conn)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(KeyRecord {
                    key_id: decode("key_registry.key_id", row.key_id)?,
                    state: KeyState::decode(row.state)?,
                    created_at: timestamp("key_registry.created_at", row.created_at)?,
                    state_changed_at: timestamp(
                        "key_registry.state_changed_at",
                        row.state_changed_at,
                    )?,
                    sealed_values: u64::try_from(row.sealed_values).map_err(|error| {
                        StoreError::InvalidStoredValue {
                            column: "count(sealed values)",
                            value: row.sealed_values.to_string(),
                            reason: error.to_string(),
                        }
                    })?,
                })
            })
            .collect()
    }

    /// Makes `key` the active key (registering it if new) and the previous
    /// active key retiring, in the caller's transaction; `None` for a
    /// tenant scope.
    pub async fn rotate_key(
        conn: &mut PgConnection,
        scope: &TenantScope,
        key: &KeyId,
    ) -> Result<Option<KeyRotation>, StoreError> {
        if !scope.is_instance() {
            return Ok(None);
        }
        let state = lock_registry_row(conn, key).await?;
        match state.map(KeyState::decode).transpose()? {
            Some(KeyState::Active) => return Ok(Some(KeyRotation::AlreadyActive)),
            Some(KeyState::Retired) => return Ok(Some(KeyRotation::Retired)),
            Some(KeyState::Retiring) | None => {}
        }
        let previous = sqlx::query_scalar!(
            "UPDATE public.key_registry r SET state = 'retiring', state_changed_at = now()
             WHERE r.state = 'active' RETURNING r.key_id",
        )
        .fetch_optional(&mut *conn)
        .await?
        .map(|id| decode("key_registry.key_id", id))
        .transpose()?;
        sqlx::query!(
            "INSERT INTO public.key_registry AS r (key_id, state) VALUES ($1, 'active')
             ON CONFLICT (key_id) DO UPDATE SET state = 'active', state_changed_at = now()",
            key.as_str(),
        )
        .execute(&mut *conn)
        .await?;
        Ok(Some(KeyRotation::Rotated { previous }))
    }

    /// Retires `key`, in the caller's transaction, unless it is active or
    /// a stored value is still sealed with it; `None` for a tenant scope.
    /// The row lock taken first waits out concurrent seals under the key,
    /// so the count that follows sees them; the foreign keys of migration
    /// `0118` refuse the change anyway if one slipped through.
    pub async fn retire_key(
        conn: &mut PgConnection,
        scope: &TenantScope,
        key: &KeyId,
    ) -> Result<Option<KeyRetirement>, StoreError> {
        if !scope.is_instance() {
            return Ok(None);
        }
        let state = lock_registry_row(conn, key).await?;
        match state.map(KeyState::decode).transpose()? {
            None => return Ok(Some(KeyRetirement::Unknown)),
            Some(KeyState::Active) => return Ok(Some(KeyRetirement::Active)),
            Some(KeyState::Retired) => return Ok(Some(KeyRetirement::AlreadyRetired)),
            Some(KeyState::Retiring) => {}
        }
        if let Some(in_use) = in_use(conn, scope, key).await? {
            return Ok(Some(in_use));
        }
        let mut savepoint = conn.begin().await?;
        let retired = sqlx::query!(
            "UPDATE public.key_registry r SET state = 'retired', state_changed_at = now()
             WHERE r.key_id = $1",
            key.as_str(),
        )
        .execute(&mut *savepoint)
        .await;
        match settle(savepoint, retired).await? {
            Ok(_) => Ok(Some(KeyRetirement::Retired)),
            // A seal the count above did not see (the row lock rules it
            // out; the foreign key is the backstop): count again.
            Err(Refusal::ParentGone | Refusal::Taken(_)) => {
                let sealed_values = sealed_values(conn, scope, key).await?;
                Ok(Some(KeyRetirement::InUse { sealed_values }))
            }
        }
    }
}

/// The foreign keys (migration `0118`) that refuse a sealed value whose
/// key is not registered or is retired.
const SEALING_KEY_CONSTRAINTS: [&str; 2] =
    ["webhooks_secret_key_fkey", "webhooks_headers_key_fkey"];

/// Whether `error` is a write refused because its sealed value's key is not
/// registered or is retired ([`StoreError::SealingKeyRefused`]).
pub(crate) fn refuses_sealing_key(error: &sqlx::Error) -> bool {
    error
        .as_database_error()
        .and_then(sqlx::error::DatabaseError::constraint)
        .is_some_and(|name| SEALING_KEY_CONSTRAINTS.contains(&name))
}

/// [`settle`] for a write that stores sealed values: a value under an
/// unregistered or retired key rolls the savepoint back and is
/// [`StoreError::SealingKeyRefused`], never [`Refusal::ParentGone`].
pub(crate) async fn settle_sealed<T>(
    savepoint: sqlx::Transaction<'_, sqlx::Postgres>,
    outcome: Result<T, sqlx::Error>,
) -> Result<Result<T, Refusal>, StoreError> {
    if outcome.as_ref().is_err_and(refuses_sealing_key) {
        savepoint.rollback().await?;
        return Err(StoreError::SealingKeyRefused);
    }
    settle(savepoint, outcome).await
}

/// Takes the registry's rotation lock (held until the transaction ends).
async fn lock_registry(conn: &mut PgConnection) -> Result<(), StoreError> {
    sqlx::query!("LOCK TABLE public.key_registry IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Takes the registry's rotation lock and `key`'s row lock; `key`'s state
/// text, `None` when it is not registered.
async fn lock_registry_row(
    conn: &mut PgConnection,
    key: &KeyId,
) -> Result<Option<String>, StoreError> {
    lock_registry(conn).await?;
    Ok(sqlx::query_scalar!(
        "SELECT r.state FROM public.key_registry r WHERE r.key_id = $1 FOR UPDATE",
        key.as_str(),
    )
    .fetch_optional(&mut *conn)
    .await?)
}

/// [`KeyRetirement::InUse`] when stored values are sealed with `key`.
async fn in_use(
    conn: &mut PgConnection,
    scope: &TenantScope,
    key: &KeyId,
) -> Result<Option<KeyRetirement>, StoreError> {
    let sealed_values = sealed_values(conn, scope, key).await?;
    Ok((sealed_values > 0).then_some(KeyRetirement::InUse { sealed_values }))
}

/// How many stored values are sealed with registered key `key`.
async fn sealed_values(
    conn: &mut PgConnection,
    scope: &TenantScope,
    key: &KeyId,
) -> Result<u64, StoreError> {
    let records = ManageCatalog::key_records(conn, scope, Some(key)).await?;
    match records.as_slice() {
        [record] => Ok(record.sealed_values),
        _ => Err(StoreError::InvalidStoredValue {
            column: "key_registry.key_id",
            value: key.as_str().to_owned(),
            reason: format!("{} rows for a locked key", records.len()),
        }),
    }
}

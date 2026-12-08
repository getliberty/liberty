//! Registering the first active key (`key.init`, and every front end's
//! start-up on an install whose registry has no active key; decision
//! `2026-12-18-key-registry-start-up`). The emptiness check runs under the
//! rotation lock, so two hosts that start at once never both activate a key:
//! the second sees the first one's key and is answered
//! [`KeyRegistration::OtherActive`].
//! Human review: secrets, concurrency.

use liberty_core::KeyId;
use sqlx::PgConnection;

use super::{KeyRotation, lock_registry};
use crate::error::StoreError;
use crate::manage::scope::{ManageCatalog, TenantScope};

/// What [`ManageCatalog::register_key`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyRegistration {
    /// No key was active; the key is active now.
    Registered,
    /// The key was active already; nothing changed.
    AlreadyActive,
    /// Another key is active; nothing changed.
    OtherActive {
        /// The active key.
        active: KeyId,
    },
    /// The key is retired and can never seal again; nothing changed.
    Retired,
}

impl ManageCatalog {
    /// Makes `key` the active key when no key is active, in the caller's
    /// transaction; `None` for a tenant scope. Keys already registered
    /// (the retiring keys migration `0118` registered for values sealed
    /// before it) keep their state. Takes the locks of
    /// [`rotate_key`](Self::rotate_key), in its order: `key_registry` in
    /// `SHARE ROW EXCLUSIVE` mode, then `key`'s row `FOR UPDATE`; the active
    /// key is read after the table lock, so it sees every committed
    /// registration.
    pub async fn register_key(
        conn: &mut PgConnection,
        scope: &TenantScope,
        key: &KeyId,
    ) -> Result<Option<KeyRegistration>, StoreError> {
        if !scope.is_instance() {
            return Ok(None);
        }
        lock_registry(conn).await?;
        let registry = Self::rewrap_keys(conn, scope).await?;
        if let Some(active) = registry.active.filter(|active| active != key) {
            return Ok(Some(KeyRegistration::OtherActive { active }));
        }
        let rotation = Self::rotate_key(conn, scope, key).await?;
        Ok(rotation.map(|rotation| match rotation {
            KeyRotation::Rotated { .. } => KeyRegistration::Registered,
            KeyRotation::AlreadyActive => KeyRegistration::AlreadyActive,
            KeyRotation::Retired => KeyRegistration::Retired,
        }))
    }
}

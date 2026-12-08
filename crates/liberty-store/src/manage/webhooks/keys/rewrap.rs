//! The re-wrap job's statements: the registry's active and retiring keys,
//! one batch of hooks with a value sealed under a retiring key (locked
//! `FOR NO KEY UPDATE SKIP LOCKED`, so concurrent jobs and hook writes never
//! wait on each other and never touch one row twice, while the enqueue
//! worker's message inserts, whose foreign key shares the hook's key
//! (`FOR KEY SHARE`), neither block nor starve it), and the re-wrapped bytes
//! written back. Instance work: every statement takes `scope.is_instance()`
//! as `$1`, so a tenant scope reads and changes nothing.
//!
//! A re-wrap does not change `updated_at`: the plaintext is the same, so
//! nothing a client sees changed. Human review: secrets, concurrency.

use liberty_core::{KeyId, WebhookId};
use sqlx::PgConnection;

use super::{KeyState, refuses_sealing_key};
use crate::catalog::decode;
use crate::error::StoreError;
use crate::manage::scope::{ManageCatalog, TenantScope};

/// The keys a re-wrap batch works with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RewrapKeys {
    /// The key values move to; `None` before the first `key.rotate`.
    pub active: Option<KeyId>,
    /// The keys values move away from.
    pub retiring: Vec<KeyId>,
}

/// A hook with a value sealed under a retiring key, locked for the batch.
/// Never prints the sealed bytes.
pub struct SealedRow {
    /// The hook.
    pub webhook_id: WebhookId,
    /// `webhooks.secret_sealed`.
    pub secret: Option<Vec<u8>>,
    /// `webhooks.headers_sealed`.
    pub headers: Option<Vec<u8>>,
}

impl std::fmt::Debug for SealedRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedRow")
            .field("webhook_id", &self.webhook_id)
            .finish_non_exhaustive()
    }
}

impl ManageCatalog {
    /// The registry's active key and its retiring keys.
    pub async fn rewrap_keys(
        conn: &mut PgConnection,
        scope: &TenantScope,
    ) -> Result<RewrapKeys, StoreError> {
        let rows = sqlx::query!(
            "SELECT r.key_id, r.state FROM public.key_registry r
             WHERE $1::boolean AND r.state <> 'retired' ORDER BY r.created_at, r.key_id",
            scope.is_instance(),
        )
        .fetch_all(conn)
        .await?;
        let mut keys = RewrapKeys {
            active: None,
            retiring: Vec::with_capacity(rows.len()),
        };
        for row in rows {
            let id = decode("key_registry.key_id", row.key_id)?;
            match KeyState::decode(row.state)? {
                KeyState::Active => keys.active = Some(id),
                KeyState::Retiring => keys.retiring.push(id),
                // The statement leaves retired keys out.
                KeyState::Retired => {}
            }
        }
        Ok(keys)
    }

    /// At most `limit` hooks after `after` (by id) with a value sealed
    /// under one of `retiring`, in id order, locked for the caller's
    /// transaction; rows another transaction holds are skipped (a later
    /// batch takes them). O(limit · log hooks) through the partial key-id
    /// indexes.
    pub async fn lock_sealed_batch(
        conn: &mut PgConnection,
        scope: &TenantScope,
        retiring: &[KeyId],
        after: Option<&WebhookId>,
        limit: u16,
    ) -> Result<Vec<SealedRow>, StoreError> {
        let ids: Vec<&str> = retiring.iter().map(KeyId::as_str).collect();
        let rows = sqlx::query!(
            "SELECT w.webhook_id, w.secret_sealed, w.headers_sealed FROM public.webhooks w
             WHERE $1::boolean AND (w.secret_key_id = ANY($2) OR w.headers_key_id = ANY($2))
               AND ($3::text IS NULL OR w.webhook_id > $3)
             ORDER BY w.webhook_id LIMIT $4 FOR NO KEY UPDATE SKIP LOCKED",
            scope.is_instance(),
            &ids as &[&str],
            after.map(WebhookId::as_str),
            i64::from(limit),
        )
        .fetch_all(conn)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(SealedRow {
                    webhook_id: decode("webhooks.webhook_id", row.webhook_id)?,
                    secret: row.secret_sealed,
                    headers: row.headers_sealed,
                })
            })
            .collect()
    }

    /// Writes re-wrapped bytes to hook `id` (locked by
    /// [`lock_sealed_batch`](Self::lock_sealed_batch)); `None` keeps a
    /// column as it is. The foreign keys refuse bytes under a key that is
    /// not registered or retired.
    pub async fn store_rewrapped(
        conn: &mut PgConnection,
        scope: &TenantScope,
        id: &WebhookId,
        secret: Option<&[u8]>,
        headers: Option<&[u8]>,
    ) -> Result<(), StoreError> {
        let stored = sqlx::query!(
            "UPDATE public.webhooks w
             SET secret_sealed = coalesce($3, w.secret_sealed),
                 headers_sealed = coalesce($4, w.headers_sealed)
             WHERE $1::boolean AND w.webhook_id = $2",
            scope.is_instance(),
            id.as_str(),
            secret,
            headers,
        )
        .execute(&mut *conn)
        .await;
        match stored {
            Ok(_) => Ok(()),
            Err(error) if refuses_sealing_key(&error) => Err(StoreError::SealingKeyRefused),
            Err(error) => Err(error.into()),
        }
    }
}

//! `key.rewrap`: one bounded batch of the key re-wrap job (decision
//! `2026-12-18-key-registry-rewrap`). It moves stored values sealed under a
//! retiring key to the active key by re-wrapping their data keys only: the
//! ciphertext, its nonce and the plaintext stay as they are, so a
//! concurrent webhook delivery reads either the old or the new bytes and
//! opens both (the retiring key stays in the key file until `key.retire`).
//!
//! One implementation, two drivers: `liberty key rewrap` runs it through
//! the pipeline as the local operator (audited as such), and `liberty
//! serve`'s worker through [`Service::rewrap_batch`] as the instance itself
//! (audited with actor kind `system`). Each batch is one transaction over at
//! most `ManagementLimits::KEY_REWRAP_BATCH` hooks, locked `FOR UPDATE SKIP
//! LOCKED`; the job keeps no state but the data, so an interrupted run
//! resumes where values are still sealed under a retiring key. A value that
//! does not open (its key is missing from the key file, or it was altered)
//! stays as it is and is answered in `skipped`, by hook id and reason, for
//! the driver to report; the audit row counts it.
//! Human review: secrets, concurrency.

use futures_util::future::BoxFuture;
use liberty_core::{KeyId, ManagementLimits, WebhookId};
use liberty_store::{ManageCatalog, SealedRow, TenantScope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use crate::audit::{Change, Fields, Subject};
use crate::catalog::Command as _;
use crate::error::{Error, Result};
use crate::secrets::{KeyProvider, Plaintext, Rewrap, Sealed};
use crate::service::{Applied, Call, Handler, ManageTx, Service};
use crate::webhook::{HeaderBlock, SealedColumn, WebhookSecret, aad};

/// The audit actor id of `liberty serve`'s re-wrap worker.
const JOB: &str = "key-rewrap";

/// `key.rewrap`: re-wrap one batch of values sealed under retiring keys.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyRewrap {
    /// Resume after this hook (the previous batch's `last`).
    #[schemars(with = "Option<String>")]
    pub after: Option<WebhookId>,
}

/// A value a batch could not re-wrap. Ids and the typed reason only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Skipped {
    /// The hook.
    #[schemars(with = "String")]
    pub webhook: WebhookId,
    /// `secret` or `headers`.
    #[schemars(extend("enum" = ["secret", "headers"]))]
    pub value: &'static str,
    /// Why it did not open (`SealError`'s text, which names no secret).
    pub reason: String,
}

/// What one batch did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Rewrapped {
    /// The key values moved to; `None` while no key is active.
    #[schemars(with = "Option<String>")]
    pub active_key: Option<KeyId>,
    /// Values re-wrapped in this batch.
    pub rewrapped: u64,
    /// Values that did not open and stay under their retiring key.
    pub skipped: Vec<Skipped>,
    /// The last hook of the batch: the next batch's `after`.
    #[schemars(with = "Option<String>")]
    pub last: Option<WebhookId>,
    /// Whether the batch was full, so more values may remain.
    pub more: bool,
}

impl Rewrapped {
    fn idle(active_key: Option<KeyId>) -> Self {
        Self {
            active_key,
            rewrapped: 0,
            skipped: Vec::new(),
            last: None,
            more: false,
        }
    }

    fn change(&self) -> Change {
        let mut after = Fields::new()
            .with("rewrapped", &self.rewrapped)
            .with("skipped", &(self.skipped.len() as u64));
        if let Some(active) = &self.active_key {
            after = after.with("activeKey", active);
        }
        Change::updated(Fields::new(), after)
    }
}

impl Handler for KeyRewrap {
    fn subject(&self) -> Subject {
        Subject::Instance
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::updated(Fields::new(), Fields::new()))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Rewrapped>>> {
        Box::pin(async move {
            let keys = call.keys()?;
            let done = batch(tx.conn(), call.scope(), keys, self.after.as_ref()).await?;
            let change = done.change();
            Ok(Applied {
                output: done,
                change,
            })
        })
    }
}

impl Service {
    /// One `key.rewrap` batch run by the instance itself (`liberty
    /// serve`'s worker), in its own transaction, audited with actor kind
    /// `system` when it re-wrapped or skipped anything. Without a key
    /// file, [`Error::KeysUnavailable`].
    pub async fn rewrap_batch(&self, after: Option<&WebhookId>) -> Result<Rewrapped> {
        let keys = self.job_keys()?;
        let mut job = self.begin_job(JOB).await?;
        let done = batch(job.tx.conn(), &job.scope, keys, after).await?;
        let change = done.change();
        let changed = done.rewrapped > 0 || !done.skipped.is_empty();
        let audited = changed.then_some((KeyRewrap::ENTRY.name(), &Subject::Instance, &change));
        job.commit(audited).await?;
        Ok(done)
    }
}

/// One batch on `conn`: refuses to run when this process's primary key is
/// not the registry's active key ([`Error::KeyFileStale`]), since it would
/// move values to the wrong key.
async fn batch(
    conn: &mut PgConnection,
    scope: &TenantScope,
    keys: &dyn KeyProvider,
    after: Option<&WebhookId>,
) -> Result<Rewrapped> {
    let registry = ManageCatalog::rewrap_keys(conn, scope).await?;
    let primary = keys.primary();
    if registry.active.as_ref() != Some(primary) {
        if registry.active.is_none() && registry.retiring.is_empty() {
            return Ok(Rewrapped::idle(None));
        }
        return Err(Error::KeyFileStale {
            primary: primary.clone(),
            active: registry.active,
        });
    }
    if registry.retiring.is_empty() {
        return Ok(Rewrapped::idle(registry.active));
    }
    let limit = ManagementLimits::KEY_REWRAP_BATCH.get();
    let rows =
        ManageCatalog::lock_sealed_batch(conn, scope, &registry.retiring, after, limit).await?;
    let mut done = Rewrapped::idle(registry.active);
    for row in &rows {
        let secret = column::<WebhookSecret>(row, SealedColumn::Secret, keys, &mut done);
        let headers = column::<HeaderBlock>(row, SealedColumn::Headers, keys, &mut done);
        if secret.is_some() || headers.is_some() {
            ManageCatalog::store_rewrapped(
                conn,
                scope,
                &row.webhook_id,
                secret.as_deref(),
                headers.as_deref(),
            )
            .await?;
        }
    }
    done.more = rows.len() == usize::from(limit);
    done.last = rows.into_iter().last().map(|row| row.webhook_id);
    Ok(done)
}

/// `row`'s `column` re-wrapped under the primary key: its new bytes, or
/// `None` when it has none, is under the primary already, or does not open
/// (added to `done.skipped`; the value stays as it is).
fn column<T: Plaintext>(
    row: &SealedRow,
    column: SealedColumn,
    keys: &dyn KeyProvider,
    done: &mut Rewrapped,
) -> Option<Vec<u8>> {
    let bytes = match column {
        SealedColumn::Secret => row.secret.as_deref(),
        SealedColumn::Headers => row.headers.as_deref(),
    }?;
    let rewrapped = Sealed::<T>::from_bytes(bytes)
        .and_then(|sealed| sealed.rewrap(keys, &aad(&row.webhook_id, column)));
    match rewrapped {
        Ok(Rewrap::Rewrapped(sealed)) => {
            done.rewrapped += 1;
            Some(sealed.to_bytes())
        }
        Ok(Rewrap::AlreadyPrimary) => None,
        Err(error) => {
            done.skipped.push(Skipped {
                webhook: row.webhook_id.clone(),
                value: match column {
                    SealedColumn::Secret => "secret",
                    SealedColumn::Headers => "headers",
                },
                reason: error.to_string(),
            });
            None
        }
    }
}

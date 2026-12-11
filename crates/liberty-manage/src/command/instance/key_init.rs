//! The instance's first active key and the start-up check of every front
//! end with a key file (decisions `2026-12-18-key-registry-rewrap`,
//! `2026-12-18-key-registry-start-up`).
//!
//! One registration, two drivers: `liberty key init` runs `key.init`
//! through the pipeline as the local operator, and every front end that
//! seals (`serve`, `mcp`, `console`) runs [`Service::register_key_file`] at
//! start-up as the instance itself (audited with actor kind `system`, actor
//! id `key-init`). Both make the key file's primary key active only while
//! no key is active: an install that sealed values before migration `0118`
//! (which registered those values' keys as retiring, so the re-wrap job
//! moves them) or one that never ran `key init`. The store re-checks under
//! the rotation lock, so hosts that start at once register one key and the
//! others see it. A registry with an active key is never changed here: a key
//! file whose primary is not that key is [`Error::KeyFileStale`].
//!
//! The file's older keys are not registered: every key that sealed a stored
//! value is registered already (by `0118`, or by the activation that sealed
//! with it, which the foreign keys require), so an unregistered key opens
//! nothing. Human review: secrets, concurrency.

use liberty_core::KeyId;
use liberty_store::{KeyRegistration, ManageCatalog, TenantScope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use super::activation::{Activating, Activation, activation};
use super::keys::all_held;
use crate::audit::{Change, Subject};
use crate::catalog::{Command as _, TargetLevel};
use crate::error::{Conflict, Error, Missing, Result};
use crate::secrets::KeyProvider;
use crate::service::{Applied, Call, ManageTx, Service, Shaped};

/// The audit actor id of the start-up registration.
const JOB: &str = "key-init";

/// `key.init`: make `keyId`, the key file's primary key, the instance's
/// first active key. Repeating it changes nothing; with another key active
/// it is refused ([`Error::KeyFileStale`]).
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct KeyInit {
    /// The key file's last key.
    pub key_id: KeyId,
}

/// The registry after a registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Registered {
    /// The active key: the key file's primary.
    #[schemars(with = "String")]
    pub active: KeyId,
    /// The retiring keys, oldest first: the re-wrap job moves their values
    /// to the active key.
    #[schemars(with = "Vec<String>")]
    pub retiring: Vec<KeyId>,
    /// Whether this call changed anything (`false`: it was active).
    pub changed: bool,
}

impl Registered {
    fn change(&self) -> Change {
        let before = (!self.changed).then_some(&self.active);
        activation(before, &self.active)
    }
}

impl Activation for KeyInit {
    fn key(&self) -> &KeyId {
        &self.key_id
    }

    async fn activate(
        self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        keys: &dyn KeyProvider,
    ) -> Result<Applied<Registered>> {
        let done = register(tx.conn(), call.scope(), keys).await?;
        Ok(Applied {
            change: done.change(),
            output: done,
        })
    }
}

impl Shaped for KeyInit {
    type Shape = Activating;
}

impl Service {
    /// Checks that this service's key file seals with the instance's
    /// active key: its primary (last) key must be the registry's active
    /// key, else [`Error::KeyFileStale`] names the fix. Without a key file
    /// there is nothing to check.
    pub async fn check_key_file(&self) -> Result<()> {
        let keys = match self.job_keys() {
            Ok(keys) => keys,
            // Without a key file nothing is sealed, so nothing can be stale.
            Err(Error::KeysUnavailable) => return Ok(()),
            Err(other) => return Err(other),
        };
        // A read: the batch is dropped (rolled back), never committed.
        let mut job = self.begin_job(JOB).await?;
        let registry = ManageCatalog::rewrap_keys(job.tx.conn(), &job.scope).await?;
        let primary = keys.primary();
        if registry.active.as_ref() == Some(primary) {
            return Ok(());
        }
        Err(Error::KeyFileStale {
            primary: primary.clone(),
            active: registry.active,
        })
    }

    /// The start-up step of every front end with a key file, run before
    /// serving: [`check_key_file`](Self::check_key_file), and when no key
    /// is active yet, `key.init`'s registration of the key file in its own
    /// transaction, audited with actor kind `system`. The registration when
    /// this call made it; `None` when the key file was registered already
    /// (or there is none). Never changes a registry with an active key.
    pub async fn register_key_file(&self) -> Result<Option<Registered>> {
        match self.check_key_file().await {
            Err(Error::KeyFileStale { active: None, .. }) => {}
            checked => return checked.map(|()| None),
        }
        let keys = self.job_keys()?;
        let mut job = self.begin_job(JOB).await?;
        let done = register(job.tx.conn(), &job.scope, keys).await?;
        let (subject, change) = (Subject::Key(done.active.clone()), done.change());
        let audited = done
            .changed
            .then_some((KeyInit::ENTRY.name(), &subject, &change));
        job.commit(audited).await?;
        Ok(done.changed.then_some(done))
    }
}

/// Makes `keys`' primary the active key on `conn` while no key is active,
/// refusing a registry with another active key or a registered key `keys`
/// lacks; the registry it leaves.
async fn register(
    conn: &mut PgConnection,
    scope: &TenantScope,
    keys: &dyn KeyProvider,
) -> Result<Registered> {
    let primary = keys.primary();
    let registration = ManageCatalog::register_key(conn, scope, primary)
        .await?
        .ok_or(Error::NotFound(Missing::Target(TargetLevel::Instance)))?;
    let changed = match registration {
        KeyRegistration::Registered => true,
        KeyRegistration::AlreadyActive => false,
        KeyRegistration::OtherActive { active } => {
            return Err(Error::KeyFileStale {
                primary: primary.clone(),
                active: Some(active),
            });
        }
        KeyRegistration::Retired => return Err(Error::Conflict(Conflict::KeyRetired)),
    };
    if changed {
        all_held(conn, scope, keys).await?;
    }
    let registry = ManageCatalog::rewrap_keys(conn, scope).await?;
    Ok(Registered {
        active: primary.clone(),
        retiring: registry.retiring,
        changed,
    })
}

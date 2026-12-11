//! The key-encryption key registry (`key.*`; decision
//! `2026-12-18-key-registry-rewrap`):
//! - `key.list`: every registered key, its state and how many stored values
//!   it seals (the re-wrap job's progress).
//! - `key.rotate`: make the key file's primary (last) key the active key;
//!   the previous active key becomes retiring and `liberty serve`'s
//!   re-wrap job moves its values (`crate::service::rewrap`). The key must
//!   be this process's primary, so a key the key file lacks is never made
//!   active. CLI only.
//! - `key.retire`: retire a retiring key once nothing is sealed with it
//!   (the store, and the foreign keys of migration `0118`, refuse it
//!   before); confirmed with its id. CLI only.
//!
//! `key.init` and the start-up check every front end with a key file runs
//! are in `key_init`. Key ids only: the key bytes never leave the key file.
//! Human review: secrets.

use futures_util::future::BoxFuture;
use liberty_core::KeyId;
use liberty_store::{KeyRecord, KeyRetirement, KeyRotation, KeyState, ManageCatalog, TenantScope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sqlx::PgConnection;

use super::activation::{Activating, Activation, activation};
use crate::audit::{Change, Fields, Subject};
use crate::catalog::TargetLevel;
use crate::error::{Conflict, Error, Missing, Result};
use crate::secrets::KeyProvider;
use crate::service::{Applied, Call, Handler, ManageTx, ReadCommand, RowIdentity, Shaped};

/// `key.list`: the registered key-encryption keys, oldest first.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KeyList {}

/// One registered key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct KeySummary {
    /// The key's id, as in the key file.
    #[schemars(with = "String")]
    pub key_id: KeyId,
    /// `active` (seals new values), `retiring` (its values are being
    /// re-wrapped) or `retired`.
    #[schemars(extend("enum" = ["active", "retiring", "retired"]))]
    pub state: &'static str,
    /// When it was registered (RFC 3339, UTC).
    pub created_at: String,
    /// When its state last changed (RFC 3339, UTC).
    pub state_changed_at: String,
    /// Stored values sealed with it; a retiring key can be retired at 0.
    pub sealed_values: u64,
}

impl From<KeyRecord> for KeySummary {
    fn from(record: KeyRecord) -> Self {
        Self {
            key_id: record.key_id,
            state: record.state.as_str(),
            created_at: record.created_at.event_text(),
            state_changed_at: record.state_changed_at.event_text(),
            sealed_values: record.sealed_values,
        }
    }
}

impl ReadCommand for KeyList {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let records = ManageCatalog::key_records(tx.conn(), call.scope(), None).await?;
        Ok(records.into_iter().map(KeySummary::from).collect())
    }
}

/// `key.rotate`: make `keyId`, the key file's primary key, the active key.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct KeyRotate {
    /// The key file's last key (`liberty key rotate` appends it).
    pub key_id: KeyId,
}

/// What a rotation left in place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Rotated {
    /// The active key.
    #[schemars(with = "String")]
    pub active: KeyId,
    /// The key that was active before and is retiring now.
    #[schemars(with = "Option<String>")]
    pub previous: Option<KeyId>,
    /// Whether this call changed anything (`false`: it was active).
    pub changed: bool,
}

/// The audited `activeKey` field (none without a key).
pub(super) fn active(key: Option<&KeyId>) -> Fields {
    match key {
        Some(key) => Fields::new().with("activeKey", key),
        None => Fields::new(),
    }
}

impl Activation for KeyRotate {
    fn key(&self) -> &KeyId {
        &self.key_id
    }

    async fn activate(
        self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        keys: &dyn KeyProvider,
    ) -> Result<Applied<Rotated>> {
        let rotation = ManageCatalog::rotate_key(tx.conn(), call.scope(), &self.key_id)
            .await?
            .ok_or(Error::NotFound(Missing::Target(TargetLevel::Instance)))?;
        let (previous, changed) = match rotation {
            KeyRotation::Rotated { previous } => (previous, true),
            KeyRotation::AlreadyActive => (None, false),
            KeyRotation::Retired => return Err(Error::Conflict(Conflict::KeyRetired)),
        };
        if changed {
            all_held(tx.conn(), call.scope(), keys).await?;
        }
        let before = if changed {
            previous.as_ref()
        } else {
            Some(&self.key_id)
        };
        let change = activation(before, &self.key_id);
        Ok(Applied {
            output: Rotated {
                active: self.key_id,
                previous,
                changed,
            },
            change,
        })
    }
}

impl Shaped for KeyRotate {
    type Shape = Activating;
}

/// Refuses an activation that would leave a registered, unretired key out
/// of `keys` ([`Conflict::KeyNotInFile`]): values sealed with it could no
/// longer be opened. Runs under the registry lock the activation took.
pub(super) async fn all_held(
    conn: &mut PgConnection,
    scope: &TenantScope,
    keys: &dyn KeyProvider,
) -> Result<()> {
    let registered = ManageCatalog::key_records(conn, scope, None).await?;
    let stranded = registered
        .iter()
        .any(|key| key.state != KeyState::Retired && !keys.holds(&key.key_id));
    if stranded {
        return Err(Error::Conflict(Conflict::KeyNotInFile));
    }
    Ok(())
}

/// `key.retire`: retire a retiring key nothing is sealed with any more.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct KeyRetire {
    /// The key to retire.
    pub key_id: KeyId,
}

fn state(state: KeyState) -> Fields {
    Fields::new().with("retired", &(state == KeyState::Retired))
}

impl Handler for KeyRetire {
    fn subject(&self) -> Subject {
        Subject::Key(self.key_id.clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::updated(
            state(KeyState::Retiring),
            state(KeyState::Retired),
        ))
    }

    fn identity<'a>(
        &'a self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<RowIdentity>> {
        Box::pin(async move {
            let records =
                ManageCatalog::key_records(tx.conn(), call.scope(), Some(&self.key_id)).await?;
            records
                .first()
                .map(|record| RowIdentity::created_at(record.created_at.micros()))
                .ok_or(Error::NotFound(Missing::Key))
        })
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<()>>> {
        Box::pin(async move {
            let retirement = ManageCatalog::retire_key(tx.conn(), call.scope(), &self.key_id)
                .await?
                .ok_or(Error::NotFound(Missing::Target(TargetLevel::Instance)))?;
            match retirement {
                KeyRetirement::Retired => Ok(Applied {
                    output: (),
                    change: self.plan()?,
                }),
                KeyRetirement::Unknown => Err(Error::NotFound(Missing::Key)),
                KeyRetirement::Active => Err(Error::Conflict(Conflict::KeyActive)),
                KeyRetirement::AlreadyRetired => Ok(Applied {
                    output: (),
                    change: Change::updated(state(KeyState::Retired), state(KeyState::Retired)),
                }),
                KeyRetirement::InUse { .. } => Err(Error::Conflict(Conflict::KeyInUse)),
            }
        })
    }
}

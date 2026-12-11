//! [`Activation`]: a command that makes the key file's primary (last) key
//! the instance's active key (`key.init`, `key.rotate`), written once. Its
//! audit target is the key; a dry run plans the key active where none was;
//! the call's key provider must hold the key as its primary
//! ([`primary_keys`]), so a key the key file lacks is never made active.
//! [`Activating`] is the one handler shape of every activation.
//! Human review: secrets.

use std::future::Future;

use liberty_core::KeyId;

use super::keys::active;
use crate::audit::{Change, Subject};
use crate::catalog::Command;
use crate::error::{Result, ValidationError};
use crate::secrets::KeyProvider;
use crate::service::{Applied, Call, ManageTx, Shape};

/// A command that makes [`key`](Self::key) the active key.
pub(crate) trait Activation: Command {
    /// The key it activates.
    fn key(&self) -> &KeyId;

    /// Makes the key active with `keys`, the call's provider, whose primary
    /// it is.
    fn activate(
        self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        keys: &dyn KeyProvider,
    ) -> impl Future<Output = Result<Applied<Self::Output>>> + Send;
}

/// The shape of an [`Activation`].
pub(crate) struct Activating;

impl<C: Activation> Shape<C> for Activating {
    fn subject(command: &C) -> Subject {
        Subject::Key(command.key().clone())
    }

    fn plan(command: &C) -> Result<Change> {
        Ok(activation(None, command.key()))
    }

    async fn apply(command: C, call: &Call<'_>, tx: &mut ManageTx) -> Result<Applied<C::Output>> {
        let keys = primary_keys(call, command.key())?;
        command.activate(call, tx, keys).await
    }
}

/// The audit change of making `key` active; `before` was (`None`: none
/// was).
pub(super) fn activation(before: Option<&KeyId>, key: &KeyId) -> Change {
    Change::updated(active(before), active(Some(key)))
}

/// The call's key provider, refusing `key_id` unless it is the provider's
/// primary (last) key: only that key can become active.
fn primary_keys<'a>(call: &Call<'a>, key_id: &KeyId) -> Result<&'a dyn KeyProvider> {
    let keys = call.keys()?;
    let primary = keys.primary();
    if primary == key_id {
        return Ok(keys);
    }
    Err(ValidationError::Field {
        field: "keyId",
        reason: format!(
            "the key file's primary (last) key is `{primary}`: only it can become active; `liberty key rotate` appends a new key and activates it"
        ),
    }
    .into())
}

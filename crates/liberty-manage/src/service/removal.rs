//! [`Removal`]: a destructive command that deletes one row, written once.
//! It locks the row; a person's confirmation is bound to the instant the
//! row was created ([`Handler::identity`](super::Handler::identity)); its
//! check step (the role ceiling, the last administrator) runs on the
//! locked row, on a dry run too; then the row is deleted, or the command
//! is refused as missing when it went away. [`Removing`] is the one
//! handler shape of every removal.
//! Human review: auth (the check step runs on the locked row).

use std::future::Future;

use crate::audit::{Change, Subject};
use crate::catalog::Command;
use crate::error::{Error, Result};
use crate::service::confirm::RowIdentity;
use crate::service::handler::{Applied, Call};
use crate::service::port::ManageTx;
use crate::service::shape::Shape;

/// A command that deletes one row. Its input's ids are checked when the
/// input is decoded.
pub(crate) trait Removal: Command<Output = ()> {
    /// The row, locked.
    type Locked: Send + Sync;

    /// What the check step learned about the row (the role it held).
    type Held: Send + Sync;

    /// The refusal when there is no such row.
    const MISSING: Error;

    /// What it removes: the audit row's target.
    fn removes(&self) -> Subject;

    /// The audit change of removing the row (`held`: `None` before the
    /// check step has read it).
    fn removed(&self, held: Option<&Self::Held>) -> Change;

    /// The row, locked until the call ends; `None` when there is none.
    fn lock(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
    ) -> impl Future<Output = Result<Option<Self::Locked>>> + Send;

    /// When the locked row was created, in Unix microseconds.
    fn created_at(locked: &Self::Locked) -> i64;

    /// The check step, on the locked row: refuses a removal the caller may
    /// not make.
    fn check(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        locked: &Self::Locked,
    ) -> impl Future<Output = Result<Self::Held>> + Send;

    /// Deletes the row; whether one was deleted.
    fn delete(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
    ) -> impl Future<Output = Result<bool>> + Send;
}

/// The shape of a [`Removal`].
pub(crate) struct Removing;

/// The row, locked, through the check step.
async fn checked<R: Removal>(removal: &R, call: &Call<'_>, tx: &mut ManageTx) -> Result<R::Held> {
    let locked = removal.lock(call, tx).await?.ok_or(R::MISSING)?;
    removal.check(call, tx, &locked).await
}

impl<R: Removal> Shape<R> for Removing {
    fn subject(removal: &R) -> Subject {
        removal.removes()
    }

    fn plan(removal: &R) -> Result<Change> {
        Ok(removal.removed(None))
    }

    /// The check step, then the planned change.
    async fn preview(removal: &R, call: &Call<'_>, tx: &mut ManageTx) -> Result<Change> {
        checked(removal, call, tx).await?;
        Ok(removal.removed(None))
    }

    /// The row's creation instant.
    async fn identity(removal: &R, call: &Call<'_>, tx: &mut ManageTx) -> Result<RowIdentity> {
        let locked = removal.lock(call, tx).await?.ok_or(R::MISSING)?;
        Ok(RowIdentity::created_at(R::created_at(&locked)))
    }

    /// The check step, then the delete.
    async fn apply(removal: R, call: &Call<'_>, tx: &mut ManageTx) -> Result<Applied<()>> {
        let held = checked(&removal, call, tx).await?;
        if !removal.delete(call, tx).await? {
            return Err(R::MISSING);
        }
        Ok(Applied {
            output: (),
            change: removal.removed(Some(&held)),
        })
    }
}

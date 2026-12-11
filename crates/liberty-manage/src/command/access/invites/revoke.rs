//! `invite.revoke`: a pending invitation stops accepting: a [`Removal`].
//! Destructive: on the `liberty` CLI and MCP it runs only when confirmed
//! against the invitation as it is now (`Handler::identity`, by creation
//! instant). Bounded by the caller's role ceiling: a caller never revokes
//! an invitation for a role above its own (including on a dry run).
//! Human review: auth.

use std::future::{Future, ready};

use liberty_store::{LockedInvitation, ManageCatalog};

use super::{InviteStatus, Revoke, standing, within_ceiling};
use crate::audit::{Change, Subject};
use crate::error::{Error, Missing, Result};
use crate::service::{Call, ManageTx, Removal, Removing, Shaped, target_gone};

impl Removal for Revoke {
    type Locked = LockedInvitation;
    type Held = ();
    const MISSING: Error = Error::NotFound(Missing::Invitation);

    fn removes(&self) -> Subject {
        Subject::Invite(self.invite.clone())
    }

    fn removed(&self, _held: Option<&()>) -> Change {
        Change::updated(
            standing(&self.invite, InviteStatus::Pending),
            standing(&self.invite, InviteStatus::Revoked),
        )
    }

    async fn lock(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Option<LockedInvitation>> {
        ManageCatalog::lock_invitation(tx.conn(), call.scope(), &self.project, &self.invite)
            .await
            .map_err(target_gone)
    }

    fn created_at(locked: &LockedInvitation) -> i64 {
        locked.created_at
    }

    /// The caller's ceiling must admit the invitation's role.
    fn check(
        &self,
        call: &Call<'_>,
        _tx: &mut ManageTx,
        locked: &LockedInvitation,
    ) -> impl Future<Output = Result<()>> + Send {
        ready(within_ceiling(call, &locked.role_name))
    }

    async fn delete(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<bool> {
        ManageCatalog::revoke_invitation(tx.conn(), call.scope(), &self.project, &self.invite)
            .await
            .map_err(target_gone)
    }
}

impl Shaped for Revoke {
    type Shape = Removing;
}

//! A member leaves, at either roster (`member.remove`,
//! `org_member.remove`): a [`Removal`] of the locked membership, confirmed
//! against its creation instant, whose check step is [`may_change`] (the
//! caller's ceiling admits the member's role, and the tenant keeps an
//! administrator). An organization member's project memberships stay.
//! Human review: auth.

use liberty_core::UserId;
use liberty_store::LockedMember;

use super::{Roster, TenantRole, may_change, member};
use crate::audit::{Change, Subject};
use crate::catalog::Command;
use crate::error::{Error, Result};
use crate::service::{Call, ManageTx, Removal};

/// A command that takes one account out of one roster.
pub(crate) trait Leaving: Command<Output = ()> {
    /// The roster's roles.
    type Role: TenantRole;

    /// Where the member lives.
    type Roster<'a>: Roster<Role = Self::Role>
    where
        Self: 'a;

    /// The roster and the account.
    fn place(&self) -> (Self::Roster<'_>, &UserId);
}

impl<C: Leaving> Removal for C {
    type Locked = LockedMember;
    type Held = C::Role;
    const MISSING: Error = <C::Roster<'static> as Roster>::NO_MEMBER;

    fn removes(&self) -> Subject {
        Subject::User(self.place().1.clone())
    }

    fn removed(&self, held: Option<&C::Role>) -> Change {
        Change::deleted(member(self.place().1, held))
    }

    async fn lock(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<Option<LockedMember>> {
        let (roster, user) = self.place();
        roster.lock_member(call, tx, user).await
    }

    fn created_at(locked: &LockedMember) -> i64 {
        locked.created_at
    }

    async fn check(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        locked: &LockedMember,
    ) -> Result<C::Role> {
        let (roster, _) = self.place();
        may_change(&roster, call, tx, &locked.role_name, None).await
    }

    async fn delete(&self, call: &Call<'_>, tx: &mut ManageTx) -> Result<bool> {
        let (roster, user) = self.place();
        roster.remove(call, tx, user).await
    }
}

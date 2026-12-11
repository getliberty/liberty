//! A member's role change, at either roster: `set_role` changes a member's
//! role, the local operator's `add` adds an account or, for a member, makes
//! the same change, and approving an access request runs it too (after
//! locking the request). [`RoleChange`] is the one change step: its check
//! step (the role ceiling admits the new role, then [`may_change`] for a
//! member) runs on a dry run too, then the write. A [`RoleCommand`] is a
//! command made of one change; [`ChangingRole`] is its handler shape.
//! Human review: auth (privilege escalation through role changes).

use liberty_core::UserId;
use liberty_store::{LockedMember, MemberWrite};

use super::{Roster, TenantRole, may_change, member};
use crate::audit::{Change, Subject};
use crate::catalog::Command;
use crate::error::{Error, Missing, Result, ValidationError};
use crate::service::{Applied, Call, ManageTx, Shape};

/// A change of `user` to `role` at `roster`. Lock the member first
/// ([`Roster::lock_member`]).
pub(crate) struct RoleChange<'a, R: Roster> {
    roster: R,
    user: &'a UserId,
    role: R::Role,
}

impl<'a, R: Roster> RoleChange<'a, R> {
    /// The change to the role an input names.
    pub(in crate::command::access) fn new(roster: R, user: &'a UserId, role: &str) -> Result<Self> {
        Ok(Self {
            roster,
            user,
            role: R::Role::requested(role)?,
        })
    }

    /// The check step, on the membership `locked` holds (`None`: the
    /// account joins): the ceiling admits the new role and, for a member,
    /// [`may_change`]. Answers the member's role.
    pub(in crate::command::access) async fn check(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        locked: Option<&LockedMember>,
    ) -> Result<Option<R::Role>> {
        self.role.within_ceiling(call)?;
        match locked {
            Some(locked) => {
                let held = &locked.role_name;
                Ok(Some(
                    may_change(&self.roster, call, tx, held, Some(&self.role)).await?,
                ))
            }
            None => Ok(None),
        }
    }

    /// The change, after its check step: the member's role becomes the
    /// new one, or the account joins with it.
    pub(in crate::command::access) async fn run(
        &self,
        call: &Call<'_>,
        tx: &mut ManageTx,
        locked: Option<&LockedMember>,
    ) -> Result<Applied<R::Summary>> {
        let before = self.check(call, tx, locked).await?;
        let (user, name) = (self.user, self.role.stored_name());
        let after = member(user, Some(&self.role));
        let (write, change, absent) = match &before {
            Some(before) => (
                self.roster.set_role(call, tx, user, name).await?,
                Change::updated(member(user, Some(before)), after),
                R::NO_MEMBER,
            ),
            None => (
                self.roster.add(call, tx, user, name).await?,
                Change::created(after),
                Error::NotFound(Missing::User),
            ),
        };
        match write {
            MemberWrite::Written => Ok(Applied {
                output: R::summary(user, &self.role),
                change,
            }),
            MemberWrite::Missing => Err(absent),
            MemberWrite::RoleNotFound => Err(Error::NotFound(Missing::Role)),
        }
    }
}

/// What a role command does for an account that is not a member.
pub(crate) enum Absent {
    /// Refuses it (`set_role`).
    Refused,
    /// Adds it (`add`).
    Joins,
}

/// A command made of one [`RoleChange`].
pub(crate) trait RoleCommand: Command {
    /// Where the member lives.
    type Roster<'a>: Roster<Summary = Self::Output>
    where
        Self: 'a;

    /// What it does for an account that is not a member.
    const ABSENT: Absent;

    /// The roster, the account and the role the input names.
    fn parts(&self) -> (Self::Roster<'_>, &UserId, &str);
}

/// The change of the command and the member it changes, locked (`None`:
/// an account that is not a member, which only [`Absent::Joins`] admits).
async fn locked<'c, C: RoleCommand>(
    command: &'c C,
    call: &Call<'_>,
    tx: &mut ManageTx,
) -> Result<(RoleChange<'c, C::Roster<'c>>, Option<LockedMember>)> {
    let (roster, user, role) = command.parts();
    let change = RoleChange::new(roster, user, role)?;
    let locked = change.roster.lock_member(call, tx, user).await?;
    match (&locked, C::ABSENT) {
        (None, Absent::Refused) => Err(<C::Roster<'c> as Roster>::NO_MEMBER),
        _ => Ok((change, locked)),
    }
}

/// The shape of a [`RoleCommand`].
pub(crate) struct ChangingRole;

impl<C: RoleCommand> crate::service::Validate for C {
    /// The role it names.
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        let (_, _, role) = self.parts();
        <C::Roster<'_> as Roster>::Role::requested(role).map(drop)
    }
}

impl<C: RoleCommand> Shape<C> for ChangingRole {
    fn subject(command: &C) -> Subject {
        let (_, user, _) = command.parts();
        Subject::User(user.clone())
    }

    /// The member with the new role (its current role is read only when
    /// the change runs).
    fn plan(command: &C) -> Result<Change> {
        let (_, user, role) = command.parts();
        let after = <C::Roster<'_> as Roster>::Role::requested(role)?;
        Ok(Change::updated(
            member(user, None::<&<C::Roster<'_> as Roster>::Role>),
            member(user, Some(&after)),
        ))
    }

    /// Every check, no write.
    async fn preview(command: &C, call: &Call<'_>, tx: &mut ManageTx) -> Result<Change> {
        let (change, held) = locked(command, call, tx).await?;
        change.check(call, tx, held.as_ref()).await?;
        Self::plan(command)
    }

    async fn apply(command: C, call: &Call<'_>, tx: &mut ManageTx) -> Result<Applied<C::Output>> {
        let (change, held) = locked(&command, call, tx).await?;
        change.run(call, tx, held.as_ref()).await
    }
}

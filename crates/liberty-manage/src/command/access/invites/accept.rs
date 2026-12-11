//! `invite.accept`: the signed-in user spends an invitation's code and
//! joins its project with exactly the invited role, once, before the code
//! expires; with the default [`Acceptance`](crate::policy::InvitationPolicy)
//! only the invited address may. The code is the authority, not a scope:
//! the user has none in the project yet. Its inviter must still hold a role
//! whose [`RoleCeiling`](crate::policy::RoleCeiling) admits the invited
//! role, read as the acceptance commits (`Conflict::InviterOutranked`
//! otherwise; decision `2026-12-18-authorization-fixes`). Robots and the
//! local operator do not accept invitations. Lock order: the project, then
//! the invitation, as revoke and reissue take them.
//! Human review: auth, transactions.

use futures_util::future::BoxFuture;
use liberty_store::{InvitationAcceptance, InvitationInviter, Inviter, ManageCatalog};

use super::{Accept, InviteStatus, Joined, POLICY, standing};
use crate::audit::{Change, Fields, Subject};
use crate::catalog::Requirement;
use crate::error::{Conflict, Error, Missing, Result};
use crate::policy::AssignedRole;
use crate::principal::Principal;
use crate::service::{Applied, Call, Handler, ManageTx};

impl Handler for Accept {
    fn subject(&self) -> Subject {
        // The invitation is known only once the code is looked up; the
        // change names it.
        Subject::Instance
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::created(
            Fields::new().with("status", &InviteStatus::Accepted),
        ))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Joined>>> {
        Box::pin(async move {
            let Some(Principal::User(user)) = call.principal() else {
                return Err(Error::Forbidden {
                    missing: Requirement::Holder,
                });
            };
            let email_must_match = POLICY.acceptance.email_must_match();
            let digest = self.code.0.sha256();
            let inviter = ManageCatalog::lock_invitation_project(tx.conn(), &digest)
                .await?
                .ok_or(Error::NotFound(Missing::Invitation))?;
            let accepted =
                ManageCatalog::accept_invitation(tx.conn(), user, &digest, email_must_match)
                    .await?;
            let stored = match accepted {
                InvitationAcceptance::Accepted(stored) => stored,
                InvitationAcceptance::NoInvitation => {
                    return Err(Error::NotFound(Missing::Invitation));
                }
                InvitationAcceptance::AlreadyMember => {
                    return Err(Error::Conflict(Conflict::AlreadyMember));
                }
            };
            may_still_give(call, tx, &inviter, &stored.role_name).await?;
            let change = Change::updated(
                standing(&stored.id, InviteStatus::Pending).with("project", &stored.project),
                standing(&stored.id, InviteStatus::Accepted)
                    .with("project", &stored.project)
                    .with("user", user),
            );
            Ok(Applied {
                output: Joined {
                    project: stored.project,
                    role_name: stored.role_name,
                },
                change,
            })
        })
    }
}

/// Refuses unless `inviter` still holds, in the invitation's project, a
/// role whose ceiling admits `role`: the one ceiling every role assignment
/// meets. The local operator holds every role; an unknown inviter none.
/// The refusal rolls the acceptance back.
async fn may_still_give(
    call: &Call<'_>,
    tx: &mut ManageTx,
    inviter: &InvitationInviter,
    role: &str,
) -> Result<()> {
    let principal = match &inviter.by {
        Inviter::LocalOperator => return Ok(()),
        Inviter::User(id) => Principal::User(id.clone()),
        Inviter::Robot(id) => Principal::Robot(id.clone()),
        Inviter::Unknown => return Err(Error::Conflict(Conflict::InviterOutranked)),
    };
    let memberships = call.memberships_of(&principal, tx).await?;
    let ceiling = memberships.ceiling_in(&inviter.organization, &inviter.project);
    if ceiling.admits(AssignedRole::named(role)) {
        Ok(())
    } else {
        Err(Error::Conflict(Conflict::InviterOutranked))
    }
}

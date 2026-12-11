//! Issuing an accept code: `invite.create` (a new invitation) and
//! `invite.reissue` (a new code for a pending one; the old code stops
//! accepting). Either way the role is checked against the caller's
//! [`RoleCeiling`](crate::policy::RoleCeiling) and the code is answered
//! this once.
//! Human review: auth (privilege escalation, accept codes).

use futures_util::future::{BoxFuture, ready};
use liberty_auth::{InviteCode, RoleName, RoleNameError};
use liberty_core::EmailAddress;
use liberty_store::{InvitationDraft, InvitationIssue, ManageCatalog};

use super::{AcceptCode, Create, InviteStatus, Issued, POLICY, Reissue, standing};
use crate::audit::{Change, Subject};
use crate::error::{Conflict, Error, Missing, Result, ValidationError};
use crate::policy::AssignedRole;
use crate::service::{Applied, Call, Handler, ManageTx, target_gone};

/// Refuses `role` unless the caller may assign it (also an access
/// request's approval).
pub(crate) fn within_ceiling(call: &Call<'_>, role: &str) -> Result<()> {
    if call.ceiling().admits(AssignedRole::named(role)) {
        Ok(())
    } else {
        Err(Error::AboveRoleCeiling {
            role: role.to_owned(),
        })
    }
}

/// Why a role name is refused, without echoing it.
pub(crate) fn role_refusal(error: &RoleNameError) -> String {
    match error {
        RoleNameError::InvalidCharacters(_) => {
            "must contain only ASCII letters, digits, '-' or '_'".to_owned()
        }
        RoleNameError::Empty | RoleNameError::TooLong { .. } => error.to_string(),
    }
}

pub(crate) fn validate_email(email: &str) -> std::result::Result<(), ValidationError> {
    EmailAddress::check(email).map_err(|error| ValidationError::Field {
        field: "email",
        reason: error.to_string(),
    })?;
    Ok(())
}

impl crate::service::Validate for Create {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        validate_email(&self.email)?;
        RoleName::new(self.role.as_str()).map_err(|error| ValidationError::Field {
            field: "role",
            reason: role_refusal(&error),
        })?;
        Ok(())
    }
}

impl Handler for Create {
    fn subject(&self) -> Subject {
        Subject::Invite(self.id.clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::created(standing(&self.id, InviteStatus::Pending)))
    }

    fn preview<'a>(
        &'a self,
        call: &'a Call<'a>,
        _tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Change>> {
        Box::pin(ready(
            within_ceiling(call, &self.role).and_then(|()| self.plan()),
        ))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Issued>>> {
        Box::pin(async move {
            within_ceiling(call, &self.role)?;
            let code = InviteCode::generate();
            let draft = InvitationDraft {
                id: &self.id,
                project: &self.project,
                email: &self.email,
                role_name: &self.role,
                invited_by: call.actor(),
                code_sha256: &code.sha256(),
                valid_for: POLICY.valid_for,
            };
            let issued = ManageCatalog::issue_invitation(tx.conn(), call.scope(), draft)
                .await
                .map_err(target_gone)?;
            let stored = match issued {
                InvitationIssue::Issued(stored) => stored,
                InvitationIssue::RoleNotFound => return Err(Error::NotFound(Missing::Role)),
                InvitationIssue::PendingExists => {
                    return Err(Error::Conflict(Conflict::PendingInvitation));
                }
            };
            Ok(Applied {
                output: Issued {
                    invitation: stored.into(),
                    code: AcceptCode(code),
                    delivery: None,
                },
                change: self.plan()?,
            })
        })
    }
}

impl Handler for Reissue {
    fn subject(&self) -> Subject {
        Subject::Invite(self.invite.clone())
    }

    fn plan(&self) -> Result<Change> {
        let pending = standing(&self.invite, InviteStatus::Pending);
        let replaced = pending.clone().with("codeReplaced", &true);
        Ok(Change::updated(pending, replaced))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<Issued>>> {
        Box::pin(async move {
            let code = InviteCode::generate();
            let place = (&self.project, &self.invite);
            let stored = ManageCatalog::reissue_invitation(
                tx.conn(),
                call.scope(),
                place,
                call.actor(),
                &code.sha256(),
                POLICY.valid_for,
            )
            .await
            .map_err(target_gone)?
            .ok_or(Error::NotFound(Missing::Invitation))?;
            // A code for a role above the caller's would hand it out: the
            // error rolls the new code and inviter update back.
            within_ceiling(call, &stored.role_name)?;
            Ok(Applied {
                output: Issued {
                    invitation: stored.into(),
                    code: AcceptCode(code),
                    delivery: None,
                },
                change: self.plan()?,
            })
        })
    }
}

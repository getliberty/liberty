//! Human administrators can issue a code. Issuance grants no standing.
//! Acceptance rechecks the grantor and spends the digest in one transaction.

use futures_util::future::BoxFuture;
use liberty_auth::InviteCode;
use liberty_core::{Clock as _, EmailAddress, InviteId};
use liberty_store::{AdminInviteDraft, ManageCatalog};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::command::fields;
use crate::error::ValidationError;
use crate::invites::{self, AcceptCode, Delivery, InviteStatus};
use crate::policy::InvitationPolicy;
use crate::service::Validate;
use crate::{Applied, Call, Change, Command, Error, Handler, ManageTx, Missing, Result, Subject};

const PREFIX: &str = "admin-";

/// Issue an invitation to become an instance administrator.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InviteAdmin {
    /// Email address of the intended account.
    #[schemars(with = "EmailAddress")]
    pub email: String,
    #[serde(skip, default = "invites::fresh_id")]
    id: InviteId,
}

/// Secret shown only when issuing the invitation.
#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AdminIssued {
    /// Intended recipient.
    pub email: String,
    /// Expiration in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub expires_at: String,
    /// Code consumed on explicit acceptance.
    #[schemars(with = "String")]
    pub code: AcceptCode,
    /// SMTP handoff outcome when configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
}

impl AcceptCode {
    /// Distinct from bare project invitation codes.
    pub fn is_admin(&self) -> bool {
        self.expose().starts_with(PREFIX)
    }
}

/// Invalidate an outstanding administrator invitation by its recipient.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CancelAdminInvite {
    /// Address on the original invitation.
    #[schemars(with = "EmailAddress")]
    pub email: String,
}

impl Validate for CancelAdminInvite {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        invites::validate_email(&self.email)
    }
}

impl Validate for InviteAdmin {
    fn validate(&self) -> std::result::Result<(), ValidationError> {
        invites::validate_email(&self.email)
    }
}

impl Handler for CancelAdminInvite {
    fn subject(&self) -> Subject {
        Subject::Instance
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::deleted(
            crate::Fields::new().with("status", &InviteStatus::Pending),
        ))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<()>>> {
        Box::pin(async move {
            let actor = fields::user_creator(call).ok_or(Error::Forbidden {
                missing: Self::ENTRY.requires(),
            })?;
            let id =
                ManageCatalog::cancel_admin_invite(tx.conn(), call.scope(), &self.email, &actor)
                    .await?
                    .ok_or(Error::NotFound(Missing::Invitation))?;
            Ok(Applied {
                output: (),
                change: Change::deleted(invites::standing(&id, InviteStatus::Pending)),
            })
        })
    }
}

impl Handler for InviteAdmin {
    fn subject(&self) -> Subject {
        Subject::Invite(self.id.clone())
    }

    fn plan(&self) -> Result<Change> {
        Ok(Change::created(
            invites::standing(&self.id, InviteStatus::Pending).with("instanceAdmin", &true),
        ))
    }

    fn apply<'a>(
        self,
        call: &'a Call<'a>,
        tx: &'a mut ManageTx,
    ) -> BoxFuture<'a, Result<Applied<AdminIssued>>> {
        Box::pin(async move {
            let login = call
                .context
                .authenticated()
                .and_then(crate::Authenticated::console_login);
            if !InvitationPolicy::recent_admin_login(
                login,
                liberty_store::SystemClock
                    .timestamp()
                    .map_err(liberty_store::StoreError::from)?,
            ) {
                return Err(ValidationError::Field {
                    field: "email",
                    reason: "Sign out and sign in again before inviting an instance administrator."
                        .into(),
                }
                .into());
            }
            let inviter = fields::user_creator(call).ok_or(Error::Forbidden {
                missing: Self::ENTRY.requires(),
            })?;
            let code = AcceptCode::new(format!("{PREFIX}{}", InviteCode::generate().expose()));
            let draft = AdminInviteDraft {
                id: &self.id,
                email: &self.email,
                invited_by: &inviter,
                code_sha256: &code.0.sha256(),
                valid_for: InvitationPolicy::DEFAULT.valid_for,
            };
            let stored = ManageCatalog::issue_admin_invite(tx.conn(), call.scope(), draft)
                .await?
                .ok_or(Error::NotFound(Missing::Invitation))?;
            Ok(Applied {
                change: self.plan()?,
                output: AdminIssued {
                    email: stored.email,
                    expires_at: stored.expires_at.event_text(),
                    code,
                    delivery: None,
                },
            })
        })
    }
}

impl crate::Service {
    /// Register only an address invited before an account existed. A concurrent
    /// account creation invalidates this operation instead of resetting a password.
    pub async fn register_admin(
        &self,
        email: &str,
        code: &AcceptCode,
        hash: &liberty_auth::PasswordHash,
    ) -> Result<()> {
        let id = crate::command::access::ids::fresh_segment_id(liberty_core::UserId::try_new);
        let user = liberty_store::NewUser {
            id: &id,
            name: "Administrator",
            email: email.trim(),
            password_hash: Some(hash.as_str()),
        };
        self.spend_admin(code, liberty_store::AdminInviteAccount::New(user))
            .await
    }

    /// Accept for the newly authenticated account only. The store revokes
    /// older sessions in the transaction that grants standing.
    pub async fn accept_admin(
        &self,
        caller: &crate::ResolvedCaller,
        session: &liberty_auth::IssuedSession,
        code: &AcceptCode,
    ) -> Result<()> {
        let crate::Principal::User(user) = caller.principal() else {
            return Err(Error::NotFound(Missing::Invitation));
        };
        self.spend_admin(
            code,
            liberty_store::AdminInviteAccount::Existing(user, Some(session.session_id)),
        )
        .await
    }

    async fn spend_admin(
        &self,
        code: &AcceptCode,
        account: liberty_store::AdminInviteAccount<'_>,
    ) -> Result<()> {
        use liberty_store::AdminInviteAccount;
        let (catalog, issuer, _) = self.job_parts();
        let mut tx = ManageTx::begin(catalog).await?;
        let user = match &account {
            AdminInviteAccount::Existing(id, _) => *id,
            AdminInviteAccount::New(new) => new.id,
        };
        let invite = ManageCatalog::accept_admin_invite(tx.conn(), &code.0.sha256(), account)
            .await?
            .ok_or(Error::NotFound(Missing::Invitation))?;
        let after = super::super::standing(true)
            .with("invite", &invite.id)
            .with("invitedBy", &invite.invited_by)
            .with("registered", &invite.existing_user.is_none());
        let change = Change::updated(super::super::standing(false), after);
        let event = crate::AuditEvent::admin_acceptance(user, change);
        crate::audit::record(issuer, tx.conn(), &event).await?;
        tx.commit().await
    }
}

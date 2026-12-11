//! Project invitations (`invite.*`; task MU3): an inviter issues one for an
//! e-mail address and a project role, never above its own
//! (`policy::RoleCeiling`); the invitee accepts once, before it expires,
//! with the accept code shown to the inviter once (`issue`: create and
//! reissue; `revoke`; `accept`). Only the code's digest is stored, and
//! audit rows hold ids and status only, never an address or a code.
//! Human review required: tenant scope, role ceiling and accept codes.

mod accept;
mod issue;
mod revoke;

pub(crate) use issue::{role_refusal, validate_email, within_ceiling};

use std::fmt;
use std::num::NonZeroU8;

use liberty_auth::InviteCode;
use liberty_core::{EmailAddress, InviteId, ProjectId};
use liberty_store::{ManageCatalog, StoredInvitation};
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::audit::Fields;
use crate::policy::InvitationPolicy;
use crate::service::{Call, ManageTx, ReadCommand, page_limit};

/// How invitations behave (one policy; see `policy/invitation.rs`).
const POLICY: InvitationPolicy = InvitationPolicy::DEFAULT;

/// `invite.create`: invite an e-mail address to a project with a role no
/// higher than the caller's own. Answers the accept code, once.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Create {
    /// The project.
    pub project: ProjectId,
    /// The invitee's e-mail address; checked as an `EmailAddress`, whose
    /// schema states the rule, once the caller is admitted.
    #[schemars(with = "EmailAddress")]
    pub email: String,
    /// The project role accepting grants, by its stored name (`role.list`).
    pub role: String,
    /// The new invitation's id, drawn when the input is decoded, so the
    /// audit row and a dry run name it.
    #[serde(skip, default = "fresh_id")]
    id: InviteId,
}

impl Create {
    /// An invitation of `email` to `project` as `role`, under a fresh id.
    pub fn new(project: ProjectId, email: impl Into<String>, role: impl Into<String>) -> Self {
        Self {
            project,
            email: email.into(),
            role: role.into(),
            id: fresh_id(),
        }
    }

    /// The id the invitation is created under.
    pub fn id(&self) -> &InviteId {
        &self.id
    }
}

/// A fresh, opaque id ([`super::ids::fresh_segment_id`]).
pub(crate) fn fresh_id() -> InviteId {
    super::ids::fresh_segment_id(InviteId::try_new)
}

/// `invite.list`: the invitations of a project in id order, pending or
/// not, without their codes.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The project.
    pub project: ProjectId,
    /// Continue after this invitation id. Read until the page is empty.
    pub after: Option<InviteId>,
    /// Maximum results per page. Defaults to the largest supported page.
    pub limit: Option<NonZeroU8>,
}

/// `invite.revoke`: revoke a pending invitation; its code stops accepting.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Revoke {
    /// The project.
    pub project: ProjectId,
    /// The invitation.
    pub invite: InviteId,
}

/// `invite.reissue`: a new accept code for a pending invitation, shown once
/// (the Sanity CLI discards the first).
/// The old code stops accepting.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Reissue {
    /// The project.
    pub project: ProjectId,
    /// The invitation.
    pub invite: InviteId,
}

/// `invite.accept`: the signed-in user joins the invitation's project with
/// its role, spending the code.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Accept {
    /// The accept code the invitation was issued with.
    #[schemars(with = "String")]
    pub code: AcceptCode,
}

/// An invitation's accept code: in the one answer that issues it and the
/// one call that spends it. `Debug` never prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct AcceptCode(pub(crate) InviteCode);

impl AcceptCode {
    /// A presented code.
    pub fn new(raw: impl Into<String>) -> Self {
        Self(InviteCode::new(raw))
    }

    /// The code's text.
    pub fn expose(&self) -> &str {
        self.0.expose()
    }
}

impl fmt::Debug for AcceptCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Serialize for AcceptCode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.expose())
    }
}

impl<'de> Deserialize<'de> for AcceptCode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

/// Where an invitation stands. Expiry is `expiresAt`: a pending invitation
/// past it no longer accepts until it is reissued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema, strum::IntoStaticStr)]
#[serde(rename_all = "camelCase")]
#[strum(serialize_all = "camelCase")]
pub enum InviteStatus {
    /// Neither accepted nor revoked.
    Pending,
    /// Accepted; the invitee is a member.
    Accepted,
    /// Revoked.
    Revoked,
}

impl InviteStatus {
    /// The wire name, as the audit log shows it.
    pub fn name(self) -> &'static str {
        self.into()
    }
}

/// An invitation, without its code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Invitation {
    /// Its id.
    pub id: InviteId,
    /// The project it invites to.
    pub project: ProjectId,
    /// The invited e-mail address.
    pub email: String,
    /// The project role accepting grants.
    pub role_name: String,
    /// Where it stands.
    pub status: InviteStatus,
    /// When it was created, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub created_at: String,
    /// When its current code stops accepting, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub expires_at: String,
}

impl From<StoredInvitation> for Invitation {
    fn from(row: StoredInvitation) -> Self {
        let status = match (row.accepted_at, row.revoked_at) {
            (Some(_), _) => InviteStatus::Accepted,
            (None, Some(_)) => InviteStatus::Revoked,
            (None, None) => InviteStatus::Pending,
        };
        Self {
            id: row.id,
            project: row.project,
            email: row.email,
            role_name: row.role_name,
            status,
            created_at: row.created_at.event_text(),
            expires_at: row.expires_at.event_text(),
        }
    }
}

/// SMTP acceptance is distinct from delivery to the recipient's inbox.
#[derive(Debug, Clone, Copy, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Delivery {
    /// The relay accepted the message.
    Sent,
    /// The relay did not confirm acceptance. The operator can share the code.
    Failed,
}

/// Optional transport for a committed Console invitation. Never log the input.
pub trait InvitationMailer: Send + Sync {
    /// An instance administrator invitation after commit.
    fn send_admin<'a>(
        &'a self,
        invitation: &'a crate::instance::AdminIssued,
    ) -> futures_util::future::BoxFuture<'a, Delivery>;
    /// Attempt one bounded handoff after releasing the database transaction.
    fn send<'a>(&'a self, invitation: &'a Issued) -> futures_util::future::BoxFuture<'a, Delivery>;
}

/// A new or reissued invitation and its accept code, shown this once.
#[derive(Debug, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Issued {
    /// The invitation.
    pub invitation: Invitation,
    /// SMTP handoff outcome when this Console is configured to send mail.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<Delivery>,
    /// The code that accepts it: give it to the invitee.
    #[schemars(with = "String")]
    pub code: AcceptCode,
}

/// The project an accepted invitation joined, and the role it granted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Joined {
    /// The project.
    pub project: ProjectId,
    /// The role the user now holds there.
    pub role_name: String,
}

/// An invitation's audit fields: its id and status, never its address or
/// code.
pub(crate) fn standing(invite: &InviteId, status: InviteStatus) -> Fields {
    Fields::new().with("invite", invite).with("status", &status)
}

impl ReadCommand for List {
    async fn read(self, call: &Call<'_>, tx: &mut ManageTx) -> crate::Result<Self::Output> {
        let rows = ManageCatalog::invitation_page(
            tx.conn(),
            call.scope(),
            &self.project,
            self.after.as_ref(),
            page_limit(self.limit),
        )
        .await?;
        Ok(rows.into_iter().map(Invitation::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_ids_are_valid_and_distinct() {
        let (a, b) = (fresh_id(), fresh_id());
        assert_eq!(a.as_str().len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn accept_code_never_prints_but_serializes_once_issued() {
        let code = AcceptCode::new("secret-code-0123456789");
        assert_eq!(format!("{code:?}"), "InviteCode(<redacted>)");
        let accept: Accept = serde_json::from_str(r#"{"code":"secret-code-0123456789"}"#)
            .unwrap_or_else(|error| panic!("{error}"));
        assert!(!format!("{accept:?}").contains("secret"));
        assert_eq!(
            serde_json::to_string(&code).ok().as_deref(),
            Some(r#""secret-code-0123456789""#)
        );
    }
}

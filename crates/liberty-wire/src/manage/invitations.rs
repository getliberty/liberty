//! Project invitations as the Sanity CLI sends and reads them: `users invite` posts an [`InviteRequest`]
//! and discards the answer; `users list --invitations` reads [`Invite`]s
//! and keeps those neither accepted nor revoked.

use serde::{Deserialize, Serialize};

use crate::control::user::RoleRef;

/// `POST /invitations/project/<p>`: the address and the stored role name.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct InviteRequest {
    /// The invitee's e-mail address.
    pub email: String,
    /// The role's stored name (the CLI matches `--role` against
    /// `GET /projects/<p>/roles` and sends its `name`).
    pub role: String,
}

/// One invitation of `GET /invitations/project/<p>`, and the body of a
/// created one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Invite {
    /// The invited address.
    pub email: String,
    /// When it was created, RFC 3339 in UTC.
    pub created_at: String,
    /// Whether the invitee accepted it.
    pub is_accepted: bool,
    /// Whether it was revoked.
    pub is_revoked: bool,
    /// The user who accepted it. Unverified against Sanity: Liberty does
    /// not record the acceptor, so it is always `null`.
    pub accepted_by_user_id: Option<String>,
    /// The role it grants, as `{name, title}` (the CLI prints `title`).
    pub roles: Vec<RoleRef>,
}

/// The `201` answer of `POST /invitations/project/<p>`: the invitation and
/// its accept code, shown this once (Liberty sends no e-mail; the CLI
/// discards the body).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedInvite {
    /// The invitation.
    #[serde(flatten)]
    pub invite: Invite,
    /// The code that accepts it: give it to the invitee.
    pub code: String,
}

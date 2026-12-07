//! Project invitations (`public.invitations`, migration `0024_access.sql`;
//! task MF2): the shared [`StoredInvitation`] shape, its single row decoder
//! (used by the scoped [`ManageCatalog`](crate::ManageCatalog) invitation
//! statements), and the [`Invitations`] handle for read-only aggregate counts
//! (`pending_counts` in `pending_invitations.rs`). All invitation reads and
//! writes live on [`ManageCatalog`](crate::ManageCatalog). Human review: auth.

use liberty_core::{InviteId, ProjectId, Timestamp};
use time::OffsetDateTime;

use crate::access::error::timestamp;
use crate::catalog::decode;
use crate::error::StoreError;
use crate::pool::TrackedPool;

/// Read-only invitation counts on
/// [`AccessCatalog::invitations`](crate::AccessCatalog::invitations)
/// (`pending_counts`). Tenant-scoped invitation reads and writes live on
/// [`ManageCatalog`](crate::ManageCatalog).
#[derive(Debug, Clone, Copy)]
pub struct Invitations<'c> {
    pub(super) pool: &'c TrackedPool,
}

/// A stored project invitation from `public.invitations`, never carrying its
/// accept-code digest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredInvitation {
    /// Invitation identifier (`invitations.invite_id`).
    pub id: InviteId,
    /// Target project.
    pub project: ProjectId,
    /// Invited e-mail address.
    pub email: String,
    /// Role name granted on acceptance.
    pub role_name: String,
    /// Actor who issued the invitation.
    pub invited_by: String,
    /// When the invitation was created.
    pub created_at: Timestamp,
    /// When the invitation expires.
    pub expires_at: Timestamp,
    /// When the invitation was accepted, if accepted.
    pub accepted_at: Option<Timestamp>,
    /// When the invitation was revoked, if revoked.
    pub revoked_at: Option<Timestamp>,
}

/// One `public.invitations` row without its code digest; decoded by the scoped
/// management statements (`manage/projects/invitations.rs`).
pub(crate) struct InvitationRow {
    pub(crate) invite_id: String,
    pub(crate) project_id: String,
    pub(crate) email: String,
    pub(crate) role_name: String,
    pub(crate) invited_by: String,
    pub(crate) created_at: OffsetDateTime,
    pub(crate) expires_at: OffsetDateTime,
    pub(crate) accepted_at: Option<OffsetDateTime>,
    pub(crate) revoked_at: Option<OffsetDateTime>,
}

impl TryFrom<InvitationRow> for StoredInvitation {
    type Error = StoreError;

    fn try_from(row: InvitationRow) -> Result<Self, StoreError> {
        decode_row(row)
    }
}

pub(crate) fn decode_row(row: InvitationRow) -> Result<StoredInvitation, StoreError> {
    Ok(StoredInvitation {
        id: decode("invitations.invite_id", row.invite_id)?,
        project: decode("invitations.project_id", row.project_id)?,
        email: row.email,
        role_name: row.role_name,
        invited_by: row.invited_by,
        created_at: timestamp("invitations.created_at", row.created_at)?,
        expires_at: timestamp("invitations.expires_at", row.expires_at)?,
        accepted_at: row
            .accepted_at
            .map(|at| timestamp("invitations.accepted_at", at))
            .transpose()?,
        revoked_at: row
            .revoked_at
            .map(|at| timestamp("invitations.revoked_at", at))
            .transpose()?,
    })
}

impl<'c> Invitations<'c> {
    pub(crate) fn new(pool: &'c TrackedPool) -> Self {
        Self { pool }
    }
}

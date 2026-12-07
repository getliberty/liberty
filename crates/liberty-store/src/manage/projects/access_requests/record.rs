//! An access request as stored: what it asks for, where it stands, and the
//! row it decodes from.

use liberty_core::{AccessRequestId, ProjectId, Timestamp, UserId};
use time::OffsetDateTime;

use crate::access::timestamp;
use crate::catalog::decode;
use crate::error::StoreError;

/// What an access request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessRequestKind {
    /// To join the project.
    Access,
    /// Another role in a project the requester is a member of.
    Role,
}

/// Where an access request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AccessRequestStatus {
    /// Awaiting an approver.
    Pending,
    /// Approved: the requester joined or got the role.
    Accepted,
    /// Declined.
    Declined,
}

column_text!(
    AccessRequestKind,
    "access_requests.type",
    Access = "access",
    Role = "role"
);
column_text!(
    AccessRequestStatus,
    "access_requests.status",
    Pending = "pending",
    Accepted = "accepted",
    Declined = "declined"
);

/// A stored access request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredAccessRequest {
    /// Its id.
    pub id: AccessRequestId,
    /// The project it asks for.
    pub project: ProjectId,
    /// The user who asked.
    pub requested_by: UserId,
    /// What it asks for.
    pub kind: AccessRequestKind,
    /// The role asked for, if any (always for [`AccessRequestKind::Role`]).
    pub requested_role: Option<String>,
    /// The requester's note: their own text.
    pub note: Option<String>,
    /// The page the request was made from: requester-controlled text, never
    /// a trusted link.
    pub request_url: Option<String>,
    /// Where it stands.
    pub status: AccessRequestStatus,
    /// When it was made (or last renewed).
    pub created_at: Timestamp,
    /// When its status last changed.
    pub updated_at: Timestamp,
    /// The audit actor id of whoever last changed it.
    pub updated_by: String,
}

/// One `access_requests` row as selected.
pub(crate) struct AccessRequestRow {
    pub(crate) request_id: String,
    pub(crate) project_id: String,
    pub(crate) requested_by: String,
    pub(crate) kind: String,
    pub(crate) requested_role: Option<String>,
    pub(crate) note: Option<String>,
    pub(crate) request_url: Option<String>,
    pub(crate) status: String,
    pub(crate) created_at: OffsetDateTime,
    pub(crate) updated_at: OffsetDateTime,
    pub(crate) updated_by: String,
}

impl TryFrom<AccessRequestRow> for StoredAccessRequest {
    type Error = StoreError;

    fn try_from(row: AccessRequestRow) -> Result<Self, StoreError> {
        Ok(Self {
            id: decode("access_requests.request_id", row.request_id)?,
            project: decode("access_requests.project_id", row.project_id)?,
            requested_by: decode("access_requests.requested_by", row.requested_by)?,
            kind: AccessRequestKind::decode(row.kind)?,
            requested_role: row.requested_role,
            note: row.note,
            request_url: row.request_url,
            status: AccessRequestStatus::decode(row.status)?,
            created_at: timestamp("access_requests.created_at", row.created_at)?,
            updated_at: timestamp("access_requests.updated_at", row.updated_at)?,
            updated_by: row.updated_by,
        })
    }
}

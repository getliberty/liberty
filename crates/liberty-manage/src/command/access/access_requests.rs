//! Access requests (`access_request.*`): a signed-in user asks to join a
//! project (Studio's "request access", type `access`) or, as a member, for
//! another role (Studio's "ask to edit", type `role`), reads its own
//! requests and where it stands on asking (`create`); an approver lists a
//! project's requests and approves or declines one (`review`; Sanity has no
//! HTTP route for these: its web UI answers them). The decisions are
//! [`AccessRequestPolicy`]. Audit rows hold ids, type and status only, never
//! the note or the request URL.
//! Human review required: requester authority (unscoped by tenancy), the
//! role ceiling on approval, and the approval transaction.

mod create;
mod review;

use std::num::NonZeroU8;

use liberty_core::{AccessRequestId, ProjectId, UserId};
use liberty_store::{AccessRequestKind, AccessRequestStatus, StoredAccessRequest};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::audit::Fields;
use crate::policy::AccessRequestPolicy;

/// How access requests behave (one policy; see `policy/access_request.rs`).
const POLICY: AccessRequestPolicy = AccessRequestPolicy::DEFAULT;

/// What a request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RequestKind {
    /// To join a project the requester is not a member of.
    Access,
    /// Another role in a project the requester is a member of.
    Role,
}

/// Where a request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum RequestStatus {
    /// Awaiting an approver.
    Pending,
    /// Approved.
    Accepted,
    /// Declined.
    Declined,
}

/// Each enum and its store twin, variant for variant; the store's
/// `as_str` is the one home of the wire names (serde's renames are checked
/// against it).
macro_rules! twin {
    ($ty:ident <=> $store:ident { $($variant:ident),* }) => {
        impl $ty {
            /// The wire name, as the audit log shows it.
            pub fn name(self) -> &'static str {
                $store::from(self).as_str()
            }
        }

        impl From<$store> for $ty {
            fn from(stored: $store) -> Self {
                match stored {
                    $($store::$variant => Self::$variant,)*
                }
            }
        }

        impl From<$ty> for $store {
            fn from(kind: $ty) -> Self {
                match kind {
                    $($ty::$variant => Self::$variant,)*
                }
            }
        }
    };
}

twin!(RequestKind <=> AccessRequestKind { Access, Role });
twin!(RequestStatus <=> AccessRequestStatus { Pending, Accepted, Declined });

/// An access request. `note` and `request_url` are the requester's own
/// text: show them as text, never as markup or a link that was not
/// checked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct AccessRequest {
    /// Its id.
    pub id: AccessRequestId,
    /// The project it asks for.
    pub project: ProjectId,
    /// The user who asked.
    pub requested_by: UserId,
    /// What it asks for.
    #[serde(rename = "type")]
    pub kind: RequestKind,
    /// The role asked for, if any.
    pub requested_role: Option<String>,
    /// The requester's note.
    pub note: Option<String>,
    /// The page the request was made from, as the requester sent it.
    pub request_url: Option<String>,
    /// Where it stands.
    pub status: RequestStatus,
    /// When it was made, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub created_at: String,
    /// When its status last changed, in UTC.
    #[schemars(extend("format" = "date-time"))]
    pub updated_at: String,
    /// Who last changed it: the requester, or the approver who answered.
    pub updated_by: String,
}

impl From<StoredAccessRequest> for AccessRequest {
    fn from(row: StoredAccessRequest) -> Self {
        Self {
            id: row.id,
            project: row.project,
            requested_by: row.requested_by,
            kind: row.kind.into(),
            requested_role: row.requested_role,
            note: row.note,
            request_url: row.request_url,
            status: row.status.into(),
            created_at: row.created_at.event_text(),
            updated_at: row.updated_at.event_text(),
            updated_by: row.updated_by,
        }
    }
}

/// What the request-access screen should offer the caller for a project:
/// the states of Sanity's `GET /access/project/<p>/requests/state` that
/// Liberty answers (`@sanity/access-ui` `types.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Eligibility {
    /// Offer the form.
    Eligible,
    /// No such project.
    ResourceNotAvailable,
    /// The caller is a member already.
    AlreadyMember,
    /// The caller has a live pending request.
    Pending,
    /// The caller's recent request was declined.
    RecentlyDeclined,
}

/// `access_request.create`: the signed-in user asks for access to, or
/// another role in, a project. Users only; not robots.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Create {
    /// The project.
    pub project: ProjectId,
    /// What to ask for.
    pub kind: RequestKind,
    /// The role to ask for: required for [`RequestKind::Role`].
    pub requested_role: Option<String>,
    /// A note to the approvers, at most
    /// `ManagementLimits::MAX_ACCESS_REQUEST_NOTE_CHARS` characters.
    pub note: Option<String>,
    /// The page the request is made from.
    pub request_url: Option<String>,
    /// The new request's id, drawn when the input is decoded, so the audit
    /// row and a dry run name it.
    #[serde(skip, default = "fresh_id")]
    id: AccessRequestId,
}

impl Create {
    /// A request by the caller for `kind` in `project`, under a fresh id.
    pub fn new(project: ProjectId, kind: RequestKind) -> Self {
        Self {
            project,
            kind,
            requested_role: None,
            note: None,
            request_url: None,
            id: fresh_id(),
        }
    }

    /// The id the request is created under.
    pub fn id(&self) -> &AccessRequestId {
        &self.id
    }
}

/// A fresh, opaque id ([`super::ids::fresh_segment_id`]).
fn fresh_id() -> AccessRequestId {
    super::ids::fresh_segment_id(AccessRequestId::try_new)
}

/// `access_request.mine`: the signed-in user's own requests, newest first.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Mine {}

/// `access_request.state`: what the request-access screen should offer
/// the signed-in user for a project.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct State {
    /// The project.
    pub project: ProjectId,
}

/// `access_request.list`: a project's access requests in id order,
/// answered or not.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct List {
    /// The project.
    pub project: ProjectId,
    /// Continue after this request id. Read until the page is empty.
    pub after: Option<AccessRequestId>,
    /// Maximum results per page. Defaults to the largest supported page.
    pub limit: Option<NonZeroU8>,
}

/// `access_request.approve`: the requester joins the project, or gets the
/// role, with a role no higher than the approver's own.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Approve {
    /// The project.
    pub project: ProjectId,
    /// The request.
    pub request: AccessRequestId,
    /// The role to grant, by its stored name (`role.list`); defaults to the
    /// role asked for. Required when the request names none.
    pub role: Option<String>,
}

/// `access_request.decline`: the request stays, declined; its requester
/// may ask again two weeks after asking.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Decline {
    /// The project.
    pub project: ProjectId,
    /// The request.
    pub request: AccessRequestId,
}

/// A request's audit fields: ids, type and status, never its note, URL or
/// role name.
fn standing(request: &AccessRequestId, project: &ProjectId, status: RequestStatus) -> Fields {
    Fields::new()
        .with("request", request)
        .with("project", project)
        .with("status", &status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn access_request_ids_are_fresh_segment_ids() {
        let (a, b) = (fresh_id(), fresh_id());
        assert_eq!(a.as_str().len(), 32);
        assert_ne!(a, b);
    }

    #[test]
    fn access_request_names_are_sanitys() {
        fn json(value: impl Serialize) -> serde_json::Value {
            serde_json::to_value(value).unwrap_or_else(|e| panic!("{e}"))
        }
        assert_eq!(json(Eligibility::RecentlyDeclined), "recently-declined");
        assert_eq!(
            json(Eligibility::ResourceNotAvailable),
            "resource-not-available"
        );
        for kind in [RequestKind::Access, RequestKind::Role] {
            assert_eq!(json(kind), kind.name());
            assert_eq!(RequestKind::from(AccessRequestKind::from(kind)), kind);
        }
        for status in [
            RequestStatus::Pending,
            RequestStatus::Accepted,
            RequestStatus::Declined,
        ] {
            assert_eq!(json(status), status.name());
            assert_eq!(
                RequestStatus::from(AccessRequestStatus::from(status)),
                status
            );
        }
    }
}

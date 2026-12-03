//! Access requests as Studio sends and reads them (`@sanity/access-ui`
//! `types.ts` and `accessRequests.ts`, Studio's `RequestPermissionDialog.tsx`
//! and `useRoleRequestsStatus.tsx`, API versions 2024-07-01 and 2024-09-26):
//! `POST /access/project/<p>/requests`, `GET /access/requests/me` and
//! `GET /access/project/<p>/requests/state`.

use serde::{Deserialize, Serialize};

/// What a request asks for: `type` in both directions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RequestType {
    /// To join the project ("request access").
    Access,
    /// Another role in it ("ask to edit").
    Role,
}

/// The body of `POST /access/project/<p>/requests`. Studio sends `type`
/// always, `requestedRole` for a role request, and leaves `note` and
/// `requestUrl` out when it has none.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NewAccessRequest {
    /// What to ask for.
    #[serde(rename = "type")]
    pub kind: RequestType,
    /// The role asked for.
    pub requested_role: Option<String>,
    /// A note to the approvers.
    pub note: Option<String>,
    /// The page the request is made from.
    pub request_url: Option<String>,
}

/// One access request, as `AccessRequest` in `types.ts`. A request for a
/// project only: Liberty serves no organization requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessRequestReply {
    /// Its id.
    pub id: String,
    /// `pending`, `accepted` or `declined`.
    pub status: &'static str,
    /// The project id.
    pub resource_id: String,
    /// Always `project`.
    pub resource_type: &'static str,
    /// When it was made.
    pub created_at: String,
    /// When its status last changed.
    pub updated_at: String,
    /// Who last changed it.
    pub updated_by_user_id: String,
    /// Who asked.
    pub requested_by_user_id: String,
    /// The role asked for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_role: Option<String>,
    /// What it asks for.
    #[serde(rename = "type")]
    pub kind: RequestType,
    /// The requester's note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// `resourceType` of every request Liberty answers.
pub const PROJECT_RESOURCE: &str = "project";

/// The answer of `GET /access/project/<p>/requests/state`: `{"state": …}`,
/// one of `AccessRequestEligibilityState`'s states, named by `S`'s own
/// serialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct RequestState<S> {
    /// The state (`eligible`, `already-member`, …).
    pub state: S,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn studio_bodies_decode_at_both_versions() {
        // RequestPermissionDialog.tsx (2024-09-26) and accessRequests.ts
        // (2024-07-01), byte for byte as `@sanity/client` sends them.
        let role: NewAccessRequest = serde_json::from_str(
            r#"{"note":"pls","requestUrl":"https://studio.test/desk","requestedRole":"editor","type":"role"}"#,
        )
        .unwrap();
        assert_eq!(role.kind, RequestType::Role);
        assert_eq!(role.requested_role.as_deref(), Some("editor"));
        let access: NewAccessRequest =
            serde_json::from_str(r#"{"requestUrl":"https://studio.test/","type":"access"}"#)
                .unwrap();
        assert_eq!(access.kind, RequestType::Access);
        assert_eq!(access.note, None);
        assert!(serde_json::from_str::<NewAccessRequest>(r#"{"note":"x"}"#).is_err());
    }
}

//! Release action bodies (v ≥
//! 2025-02-19). A request holds release actions only or document actions
//! only. Liberty answers them in M5; until then they parse, so the refusal
//! is a typed "not supported yet", never a body error.

use liberty_core::{ReleaseId, Rev};
use serde::{Deserialize, Serialize};

/// `sanity.action.release.create`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseCreateAction<D> {
    /// The bare release id (no `_.releases.`).
    pub release_id: ReleaseId,
    /// `sanity.releaseMetadata` (default `{releaseType: 'undecided'}`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<D>,
}

/// `sanity.action.release.edit`: a patch whose paths start with
/// `metadata`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseEditAction<P> {
    /// The release id.
    pub release_id: ReleaseId,
    /// The patch.
    pub patch: P,
    /// The release document's expected `_rev`.
    #[serde(
        default,
        rename = "ifRevisionID",
        alias = "ifRevisionId",
        skip_serializing_if = "Option::is_none"
    )]
    pub if_revision_id: Option<Rev>,
}

/// `publish`, `archive`, `unarchive`, `unschedule` and `delete` of a
/// release: the release and an optional revision precondition.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseStepAction {
    /// The release id.
    pub release_id: ReleaseId,
    /// The release document's expected `_rev`.
    #[serde(
        default,
        rename = "ifRevisionID",
        alias = "ifRevisionId",
        skip_serializing_if = "Option::is_none"
    )]
    pub if_revision_id: Option<Rev>,
}

/// `sanity.action.release.schedule`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseScheduleAction {
    /// The release id.
    pub release_id: ReleaseId,
    /// ISO 8601 date-time; a past time publishes now.
    pub publish_at: String,
}

/// `sanity.action.release.import`: a whole `system.release` document, as
/// `attributes` or `document`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleaseImportAction<D> {
    /// The release id.
    pub release_id: ReleaseId,
    /// The release document.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<D>,
    /// The release document (the other spelling).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<D>,
    /// What to do when the release exists.
    pub if_exists: ReleaseIfExists,
}

/// `release.import`'s answer to an existing release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReleaseIfExists {
    /// 409.
    Fail,
    /// Do nothing.
    Ignore,
    /// Replace it.
    Replace,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn release_actions_accept_both_if_revision_spellings() {
        for field in ["ifRevisionID", "ifRevisionId"] {
            let edit: ReleaseEditAction<serde_json::Value> = serde_json::from_value(json!({
                "releaseId": "rel1",
                "patch": {"set": {"metadata.title": "T"}},
                field: "rev1"
            }))
            .unwrap();
            assert_eq!(edit.if_revision_id.unwrap().as_str(), "rev1");

            let step: ReleaseStepAction = serde_json::from_value(json!({
                "releaseId": "rel1",
                field: "rev2"
            }))
            .unwrap();
            assert_eq!(step.if_revision_id.unwrap().as_str(), "rev2");
        }
    }
}

//! Document and version action bodies, one struct
//! per `actionType`. Unknown fields are refused (Sanity answers 400,
//! `json: unknown field`). Where the client and Sanity's docs spell a field
//! differently (OQ-8), both are accepted: `draftId` or `versionId`,
//! `ifDraftRevisionId` or `ifVersionRevisionId`; the actions with a target
//! id are in `target`. `D` is a full document,
//! `P` a patch (`liberty-mutate` owns their typed forms).

use liberty_core::{DocumentId, Rev};
use serde::{Deserialize, Serialize};

/// `sanity.action.document.create`: create a draft or version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateAction<D> {
    /// The published id of the document group.
    pub published_id: DocumentId,
    /// The whole document; its `_id` is the draft or version id.
    pub attributes: D,
    /// What to do when the document exists.
    pub if_exists: IfExists,
}

/// `create`'s answer to an existing document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum IfExists {
    /// 409 `documentAlreadyExistsError`.
    Fail,
    /// Do nothing.
    Ignore,
}

/// `sanity.action.document.delete`: delete the published document and the
/// listed drafts and versions; 409 when an unlisted one exists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteAction {
    /// The published id.
    pub published_id: DocumentId,
    /// Every existing draft and version id of the group.
    #[serde(default)]
    pub include_drafts: Vec<DocumentId>,
    /// Also drop history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge: Option<bool>,
}

/// `sanity.action.document.replaceDraft` (deprecated): replace the draft
/// whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReplaceDraftAction<D> {
    /// The published id.
    pub published_id: DocumentId,
    /// The whole draft (`_id` = `drafts.…`).
    pub attributes: D,
}

/// `sanity.action.document.version.create`, in either form: from a
/// `document` (form A), or as a copy of `baseId` into `versionId` (form B).
/// Which fields a form needs is checked where the action is converted to
/// its domain form.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VersionCreateAction<D> {
    /// The published id.
    pub published_id: DocumentId,
    /// Form A: the whole version document.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub document: Option<D>,
    /// Form B: the document to copy.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_id: Option<DocumentId>,
    /// Form B: the version id to create.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version_id: Option<DocumentId>,
    /// Form B: the base document's expected `_rev`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_base_revision_id: Option<Rev>,
}

/// `sanity.action.document.version.discard`: delete a draft or version.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VersionDiscardAction {
    /// The draft or version id.
    pub version_id: DocumentId,
    /// Also drop history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purge: Option<bool>,
}

/// `sanity.action.document.version.replace`: replace a draft or version
/// whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VersionReplaceAction<D> {
    /// The whole document (`_id` = `drafts.*` or `versions.*`).
    pub document: D,
}

/// `sanity.action.document.version.unpublish`: mark the version
/// `_system.delete: true`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VersionUnpublishAction {
    /// The version id.
    pub version_id: DocumentId,
    /// The published id.
    pub published_id: DocumentId,
}

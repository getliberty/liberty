//! Draft authoring commands for Content MCP (`document.create`,
//! `document.patch`, `document.replace`). All require `drafts` ceiling.

use liberty_core::{DatasetName, DocumentId, ProjectId};
use liberty_wire::actions::{
    Action as WireAction, CreateAction, EditAction, IfExists, VersionReplaceAction,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::validate::{
    check_document_patch, checked_target, checked_unpublished_doc_id, doc_fields, require_published,
};
use super::{Write, WriteGuard};
use crate::audit::{Change, Subject};
use crate::error::ValidationError;
use crate::service::Validate;

/// What `document.create` does when the target draft or version already exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum IfExistsChoice {
    /// Fail with conflict when the document already exists (default).
    #[default]
    Fail,
    /// Leave the existing document unchanged.
    Ignore,
}

impl From<IfExistsChoice> for IfExists {
    fn from(choice: IfExistsChoice) -> Self {
        match choice {
            IfExistsChoice::Fail => Self::Fail,
            IfExistsChoice::Ignore => Self::Ignore,
        }
    }
}

/// Create a new draft (`drafts.<id>`) or release version (`versions.<rel>.<id>`)
/// document. Requires Content MCP policy `drafts` or higher.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentCreate {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The published document id of the document family (never prefixed).
    #[schemars(with = "String")]
    pub published_id: DocumentId,
    /// The full draft or version document (`_id` must be `drafts.<publishedId>`
    /// or `versions.<releaseId>.<publishedId>`, with `_type`).
    pub attributes: Map<String, Value>,
    /// What to do when the draft/version already exists (`fail` or `ignore`).
    #[serde(default)]
    pub if_exists: IfExistsChoice,
}

/// Patch an existing draft or release version (creating the draft from the
/// published document first if absent). Requires Content MCP policy `drafts`
/// or higher.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentPatch {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The published document id of the document family.
    #[schemars(with = "String")]
    pub published_id: DocumentId,
    /// The draft id (`drafts.<publishedId>`). Set either `draftId` or `versionId`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub draft_id: Option<DocumentId>,
    /// The version id (`versions.<releaseId>.<publishedId>`).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub version_id: Option<DocumentId>,
    /// `@sanity/client` patch operations (`set`, `setIfMissing`, `unset`, `inc`,
    /// `dec`, `insert`, `diffMatchPatch`, `ifRevisionID`).
    pub patch: Map<String, Value>,
}

/// Replace an existing draft (`drafts.<id>`) or release version
/// (`versions.<rel>.<id>`) document wholesale. Requires Content MCP policy
/// `drafts` or higher.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentReplace {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The replacement draft or version document (`_id` must be `drafts.*` or
    /// `versions.<releaseId>.*`, with `_type`).
    pub document: Map<String, Value>,
}

impl Validate for DocumentCreate {
    fn validate(&self) -> Result<(), ValidationError> {
        require_published(&self.published_id, "publishedId")?;
        checked_unpublished_doc_id(&self.attributes, "attributes").map(drop)
    }
}

impl Validate for DocumentPatch {
    fn validate(&self) -> Result<(), ValidationError> {
        require_published(&self.published_id, "publishedId")?;
        checked_target(self.draft_id.as_ref(), self.version_id.as_ref())?;
        check_document_patch(&self.patch)
    }
}

impl Validate for DocumentReplace {
    fn validate(&self) -> Result<(), ValidationError> {
        checked_unpublished_doc_id(&self.document, "document").map(drop)
    }
}

impl TryFrom<DocumentCreate> for Write {
    type Error = ValidationError;

    fn try_from(cmd: DocumentCreate) -> Result<Self, Self::Error> {
        let id = checked_unpublished_doc_id(&cmd.attributes, "attributes")?;
        Ok(Self {
            action: WireAction::Create(CreateAction {
                published_id: cmd.published_id,
                attributes: Value::Object(cmd.attributes),
                if_exists: cmd.if_exists.into(),
            }),
            subject: Subject::Document(id.clone()),
            change: Change::created(doc_fields(&id)),
            guard: WriteGuard::Standard,
        })
    }
}

impl TryFrom<DocumentPatch> for Write {
    type Error = ValidationError;

    fn try_from(cmd: DocumentPatch) -> Result<Self, Self::Error> {
        let target = checked_target(cmd.draft_id.as_ref(), cmd.version_id.as_ref())?;
        check_document_patch(&cmd.patch)?;
        Ok(Self {
            action: WireAction::Edit(EditAction {
                draft_id: cmd.draft_id,
                version_id: cmd.version_id,
                published_id: cmd.published_id,
                patch: Value::Object(cmd.patch),
            }),
            subject: Subject::Document(target.clone()),
            change: Change::updated(doc_fields(&target), doc_fields(&target)),
            guard: WriteGuard::Standard,
        })
    }
}

impl TryFrom<DocumentReplace> for Write {
    type Error = ValidationError;

    fn try_from(cmd: DocumentReplace) -> Result<Self, Self::Error> {
        let id = checked_unpublished_doc_id(&cmd.document, "document")?;
        Ok(Self {
            action: WireAction::VersionReplace(VersionReplaceAction {
                document: Value::Object(cmd.document),
            }),
            subject: Subject::Document(id.clone()),
            change: Change::updated(doc_fields(&id), doc_fields(&id)),
            guard: WriteGuard::Standard,
        })
    }
}

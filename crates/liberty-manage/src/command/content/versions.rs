//! Release version creation (`version.create`) and draft/version discarding
//! (`document.discard`, own-only at `drafts`, any draft at `publish` with
//! destructive confirmation).

use liberty_core::{DatasetName, DocumentId, DocumentVariant, ProjectId, Rev};
use liberty_wire::actions::{
    Action as WireAction, DiscardAction, VersionCreateAction, VersionDiscardAction,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Map, Value};

use super::validate::{checked_target, checked_unpublished_doc_id, doc_fields, require_published};
use super::{ConfirmTarget, Write, WriteGuard};
use crate::audit::{Change, Subject};
use crate::error::{Missing, ValidationError};
use crate::service::Validate;

/// Create a document version inside a content release, either from a full
/// `document` body or by copying `baseId` into `versionId`. Requires Content
/// MCP policy `drafts` or higher.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VersionCreate {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The published document id of the document family.
    #[schemars(with = "String")]
    pub published_id: DocumentId,
    /// Form A: the full version document (`_id` = `versions.<releaseId>.<publishedId>`).
    #[serde(default)]
    pub document: Option<Map<String, Value>>,
    /// Form B: the base document id to copy from.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub base_id: Option<DocumentId>,
    /// Form B: the new version id (`versions.<releaseId>.<publishedId>`).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub version_id: Option<DocumentId>,
    /// Form B: expected `_rev` of `baseId`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub if_base_revision_id: Option<Rev>,
}

/// Discard a draft (`drafts.<id>`) or release version (`versions.<rel>.<id>`).
/// At `drafts` level, allowed ONLY when every revision of the draft/version was
/// written by the caller (and `purge` is false); discarding any other draft or
/// purging history requires `publish` level and typed-id confirmation.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentDiscard {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The draft id (`drafts.<id>`). Set either `draftId` or `versionId`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub draft_id: Option<DocumentId>,
    /// The version id (`versions.<releaseId>.<id>`).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub version_id: Option<DocumentId>,
    /// Also purge history (requires `publish` level and `editHistory` grant).
    #[serde(default)]
    pub purge: bool,
}

impl Validate for VersionCreate {
    fn validate(&self) -> Result<(), ValidationError> {
        require_published(&self.published_id, "publishedId")?;
        match (&self.document, &self.base_id, &self.version_id) {
            (Some(doc), None, None) if self.if_base_revision_id.is_none() => {
                let id = checked_unpublished_doc_id(doc, "document")?;
                if !matches!(id.variant(), DocumentVariant::Version(_)) {
                    return Err(ValidationError::Field {
                        field: "document",
                        reason: "`_id` must be a release version id (`versions.<rel>.<id>`)"
                            .to_owned(),
                    });
                }
                Ok(())
            }
            (None, Some(_), Some(version)) => {
                if !matches!(version.variant(), DocumentVariant::Version(_)) {
                    return Err(ValidationError::Field {
                        field: "versionId",
                        reason: "must be a release version id (`versions.<rel>.<id>`)".to_owned(),
                    });
                }
                Ok(())
            }
            _ => Err(ValidationError::Field {
                field: "document",
                reason: "provide either `document`, or `baseId` and `versionId`".to_owned(),
            }),
        }
    }
}

impl Validate for DocumentDiscard {
    fn validate(&self) -> Result<(), ValidationError> {
        checked_target(self.draft_id.as_ref(), self.version_id.as_ref()).map(drop)
    }
}

impl TryFrom<VersionCreate> for Write {
    type Error = ValidationError;

    fn try_from(cmd: VersionCreate) -> Result<Self, Self::Error> {
        let target = match (&cmd.document, &cmd.version_id) {
            (Some(doc), None) => checked_unpublished_doc_id(doc, "document")?,
            (None, Some(id)) => id.clone(),
            _ => {
                return Err(ValidationError::Field {
                    field: "document",
                    reason: "provide either `document`, or `baseId` and `versionId`".to_owned(),
                });
            }
        };
        Ok(Self {
            action: WireAction::VersionCreate(VersionCreateAction {
                published_id: cmd.published_id,
                document: cmd.document.map(Value::Object),
                base_id: cmd.base_id,
                version_id: cmd.version_id,
                if_base_revision_id: cmd.if_base_revision_id,
            }),
            subject: Subject::Document(target.clone()),
            change: Change::created(doc_fields(&target)),
            guard: WriteGuard::Standard,
        })
    }
}

impl TryFrom<DocumentDiscard> for Write {
    type Error = ValidationError;

    fn try_from(cmd: DocumentDiscard) -> Result<Self, Self::Error> {
        let target = checked_target(cmd.draft_id.as_ref(), cmd.version_id.as_ref())?;
        let purge = cmd.purge.then_some(true);
        let action = match target.variant() {
            DocumentVariant::Version(_) => WireAction::VersionDiscard(VersionDiscardAction {
                version_id: target.clone(),
                purge,
            }),
            _ => WireAction::Discard(DiscardAction {
                draft_id: Some(target.clone()),
                version_id: None,
                purge,
            }),
        };
        let subject = Subject::Document(target.clone());
        Ok(Self {
            action,
            subject: subject.clone(),
            change: Change::deleted(doc_fields(&target)),
            guard: WriteGuard::Discard {
                target_doc: target.clone(),
                purge: cmd.purge,
                confirm: ConfirmTarget {
                    subject,
                    doc_ids: vec![target],
                    missing: Missing::Document,
                },
            },
        })
    }
}

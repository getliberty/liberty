//! Publish-level document lifecycle commands for Content MCP (`publish`
//! ceiling; `document.unpublish` and `document.delete` require destructive
//! typed-id confirmation).

use liberty_core::{DatasetName, DocumentId, DocumentVariant, ProjectId, Rev};
use liberty_wire::actions::{
    Action as WireAction, DeleteAction, PublishAction, UnpublishAction, VersionUnpublishAction,
};
use schemars::JsonSchema;
use serde::Deserialize;

use super::validate::{
    checked_target, doc_fields, require_published, require_unpublished,
    validate_published_and_target,
};
use super::{ConfirmTarget, Write, WriteGuard};
use crate::audit::{Change, Subject};
use crate::error::{Missing, ValidationError};
use crate::service::Validate;

/// Publish a draft (`drafts.<id>`) or release version (`versions.<rel>.<id>`)
/// to its live published document. Requires Content MCP policy `publish`.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentPublish {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The published document id.
    #[schemars(with = "String")]
    pub published_id: DocumentId,
    /// The draft id to publish. Set either `draftId` or `versionId`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub draft_id: Option<DocumentId>,
    /// The version id to publish.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub version_id: Option<DocumentId>,
    /// Expected `_rev` of the draft/version.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub if_draft_revision_id: Option<Rev>,
    /// Expected `_rev` of the published document.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub if_published_revision_id: Option<Rev>,
}

/// Unpublish a live document back to a draft, or mark a release version to
/// unpublish when the release runs. Destructive: requires Content MCP policy
/// `publish` and typed-id confirmation.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentUnpublish {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The published document id to unpublish.
    #[schemars(with = "String")]
    pub published_id: DocumentId,
    /// Draft id to keep or create (`drafts.<publishedId>`). Set either `draftId` or `versionId`.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub draft_id: Option<DocumentId>,
    /// Version id to mark for unpublish (`versions.<releaseId>.<publishedId>`).
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub version_id: Option<DocumentId>,
}

/// Delete a published document and any listed drafts/versions. Destructive:
/// requires Content MCP policy `publish` and typed-id confirmation.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DocumentDelete {
    /// The selected project.
    pub project: ProjectId,
    /// The target dataset.
    pub dataset: DatasetName,
    /// The published document id to delete.
    #[schemars(with = "String")]
    pub published_id: DocumentId,
    /// Existing draft and version ids of the document family to delete with it.
    #[serde(default)]
    #[schemars(with = "Vec<String>")]
    pub include_drafts: Vec<DocumentId>,
    /// Also purge history (requires `editHistory` grant).
    #[serde(default)]
    pub purge: bool,
}

impl Validate for DocumentPublish {
    fn validate(&self) -> Result<(), ValidationError> {
        validate_published_and_target(
            &self.published_id,
            self.draft_id.as_ref(),
            self.version_id.as_ref(),
        )
    }
}

impl Validate for DocumentUnpublish {
    fn validate(&self) -> Result<(), ValidationError> {
        validate_published_and_target(
            &self.published_id,
            self.draft_id.as_ref(),
            self.version_id.as_ref(),
        )
    }
}

impl Validate for DocumentDelete {
    fn validate(&self) -> Result<(), ValidationError> {
        require_published(&self.published_id, "publishedId")?;
        for draft in &self.include_drafts {
            require_unpublished(draft, "includeDrafts")?;
        }
        Ok(())
    }
}

impl TryFrom<DocumentPublish> for Write {
    type Error = ValidationError;

    fn try_from(cmd: DocumentPublish) -> Result<Self, Self::Error> {
        let source = checked_target(cmd.draft_id.as_ref(), cmd.version_id.as_ref())?;
        Ok(Self {
            action: WireAction::Publish(PublishAction {
                draft_id: cmd.draft_id,
                version_id: cmd.version_id,
                published_id: cmd.published_id.clone(),
                if_draft_revision_id: cmd.if_draft_revision_id,
                if_published_revision_id: cmd.if_published_revision_id,
            }),
            subject: Subject::Document(cmd.published_id.clone()),
            change: Change::updated(doc_fields(&source), doc_fields(&cmd.published_id)),
            guard: WriteGuard::Standard,
        })
    }
}

impl TryFrom<DocumentUnpublish> for Write {
    type Error = ValidationError;

    fn try_from(cmd: DocumentUnpublish) -> Result<Self, Self::Error> {
        let target = checked_target(cmd.draft_id.as_ref(), cmd.version_id.as_ref())?;
        let action = match target.variant() {
            DocumentVariant::Version(_) => WireAction::VersionUnpublish(VersionUnpublishAction {
                version_id: target,
                published_id: cmd.published_id.clone(),
            }),
            _ => WireAction::Unpublish(UnpublishAction {
                draft_id: Some(target),
                version_id: None,
                published_id: cmd.published_id.clone(),
            }),
        };
        let subject = Subject::Document(cmd.published_id.clone());
        Ok(Self {
            action,
            subject: subject.clone(),
            change: Change::deleted(doc_fields(&cmd.published_id)),
            guard: WriteGuard::Destructive(ConfirmTarget {
                subject,
                doc_ids: vec![cmd.published_id],
                missing: Missing::Document,
            }),
        })
    }
}

impl TryFrom<DocumentDelete> for Write {
    type Error = ValidationError;

    fn try_from(cmd: DocumentDelete) -> Result<Self, Self::Error> {
        let mut doc_ids = vec![cmd.published_id.clone()];
        doc_ids.extend(cmd.include_drafts.iter().cloned());
        let subject = Subject::Document(cmd.published_id.clone());
        Ok(Self {
            action: WireAction::Delete(DeleteAction {
                published_id: cmd.published_id.clone(),
                include_drafts: cmd.include_drafts,
                purge: cmd.purge.then_some(true),
            }),
            subject: subject.clone(),
            change: Change::deleted(doc_fields(&cmd.published_id)),
            guard: WriteGuard::Destructive(ConfirmTarget {
                subject,
                doc_ids,
                missing: Missing::Document,
            }),
        })
    }
}

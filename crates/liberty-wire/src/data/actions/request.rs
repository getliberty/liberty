//! `POST /v{v}/data/actions/{dataset}`: the
//! request envelope, the action tagged by `actionType`, and the response.

use liberty_core::TransactionId;
use serde::{Deserialize, Serialize};

use super::document::{
    CreateAction, DeleteAction, ReplaceDraftAction, VersionCreateAction, VersionDiscardAction,
    VersionReplaceAction, VersionUnpublishAction,
};
use super::release::{
    ReleaseCreateAction, ReleaseEditAction, ReleaseImportAction, ReleaseScheduleAction,
    ReleaseStepAction,
};
use super::target::{DiscardAction, EditAction, PublishAction, UnpublishAction};
use super::variant::{
    DocumentVariantCreateAction, DocumentVariantDeleteAction, DocumentVariantEditAction,
    DocumentVariantPublishAction, DocumentVariantUnpublishAction, VariantDefinitionCreateAction,
    VariantDefinitionDeleteAction, VariantDefinitionEditAction,
};

/// The body of an actions request: one atomic transaction. Unknown fields
/// are refused (400).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActionsRequest<D = serde_json::Value, P = serde_json::Value> {
    /// The actions, applied in order.
    pub actions: Vec<Action<D, P>>,
    /// The client's transaction id; generated when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction_id: Option<TransactionId>,
    /// Treat cross-dataset references as weak.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_cross_dataset_reference_validation: bool,
    /// Validate without committing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dry_run: bool,
}

/// A successful actions response: the transaction id only. Studio waits
/// for that id on the listener, not for this body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionsResponse {
    /// The transaction id; the new `_rev` of every document written. Left
    /// out when the document actions changed nothing (oracle
    /// `document-actions`: a delete of a missing document answers `{}`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transaction_id: Option<TransactionId>,
}

/// One action, by its `actionType`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "actionType")]
pub enum Action<D = serde_json::Value, P = serde_json::Value> {
    /// `sanity.action.document.create`.
    #[serde(rename = "sanity.action.document.create")]
    Create(CreateAction<D>),
    /// `sanity.action.document.edit`.
    #[serde(rename = "sanity.action.document.edit")]
    Edit(EditAction<P>),
    /// `sanity.action.document.publish`.
    #[serde(rename = "sanity.action.document.publish")]
    Publish(PublishAction),
    /// `sanity.action.document.unpublish`.
    #[serde(rename = "sanity.action.document.unpublish")]
    Unpublish(UnpublishAction),
    /// `sanity.action.document.delete`.
    #[serde(rename = "sanity.action.document.delete")]
    Delete(DeleteAction),
    /// `sanity.action.document.discard` (deprecated).
    #[serde(rename = "sanity.action.document.discard")]
    Discard(DiscardAction),
    /// `sanity.action.document.replaceDraft` (deprecated).
    #[serde(rename = "sanity.action.document.replaceDraft")]
    ReplaceDraft(ReplaceDraftAction<D>),
    /// `sanity.action.document.version.create`.
    #[serde(rename = "sanity.action.document.version.create")]
    VersionCreate(VersionCreateAction<D>),
    /// `sanity.action.document.version.discard`.
    #[serde(rename = "sanity.action.document.version.discard")]
    VersionDiscard(VersionDiscardAction),
    /// `sanity.action.document.version.replace`.
    #[serde(rename = "sanity.action.document.version.replace")]
    VersionReplace(VersionReplaceAction<D>),
    /// `sanity.action.document.version.unpublish`.
    #[serde(rename = "sanity.action.document.version.unpublish")]
    VersionUnpublish(VersionUnpublishAction),
    /// `sanity.action.release.create`.
    #[serde(rename = "sanity.action.release.create")]
    ReleaseCreate(ReleaseCreateAction<D>),
    /// `sanity.action.release.edit`.
    #[serde(rename = "sanity.action.release.edit")]
    ReleaseEdit(ReleaseEditAction<P>),
    /// `sanity.action.release.publish`.
    #[serde(rename = "sanity.action.release.publish")]
    ReleasePublish(ReleaseStepAction),
    /// `sanity.action.release.archive`.
    #[serde(rename = "sanity.action.release.archive")]
    ReleaseArchive(ReleaseStepAction),
    /// `sanity.action.release.unarchive`.
    #[serde(rename = "sanity.action.release.unarchive")]
    ReleaseUnarchive(ReleaseStepAction),
    /// `sanity.action.release.unschedule`.
    #[serde(rename = "sanity.action.release.unschedule")]
    ReleaseUnschedule(ReleaseStepAction),
    /// `sanity.action.release.delete`.
    #[serde(rename = "sanity.action.release.delete")]
    ReleaseDelete(ReleaseStepAction),
    /// `sanity.action.release.schedule`.
    #[serde(rename = "sanity.action.release.schedule")]
    ReleaseSchedule(ReleaseScheduleAction),
    /// `sanity.action.release.import`.
    #[serde(rename = "sanity.action.release.import")]
    ReleaseImport(ReleaseImportAction<D>),
    /// `sanity.action.variant.definition.create`.
    #[serde(rename = "sanity.action.variant.definition.create")]
    VariantDefinitionCreate(VariantDefinitionCreateAction<D>),
    /// `sanity.action.variant.definition.edit`.
    #[serde(rename = "sanity.action.variant.definition.edit")]
    VariantDefinitionEdit(VariantDefinitionEditAction<P>),
    /// `sanity.action.variant.definition.delete`.
    #[serde(rename = "sanity.action.variant.definition.delete")]
    VariantDefinitionDelete(VariantDefinitionDeleteAction),
    /// `sanity.action.document.variant.create`.
    #[serde(rename = "sanity.action.document.variant.create")]
    DocumentVariantCreate(DocumentVariantCreateAction<D>),
    /// `sanity.action.document.variant.edit`.
    #[serde(rename = "sanity.action.document.variant.edit")]
    DocumentVariantEdit(DocumentVariantEditAction<P>),
    /// `sanity.action.document.variant.publish`.
    #[serde(rename = "sanity.action.document.variant.publish")]
    DocumentVariantPublish(DocumentVariantPublishAction),
    /// `sanity.action.document.variant.unpublish`.
    #[serde(rename = "sanity.action.document.variant.unpublish")]
    DocumentVariantUnpublish(DocumentVariantUnpublishAction),
    /// `sanity.action.document.variant.delete`.
    #[serde(rename = "sanity.action.document.variant.delete")]
    DocumentVariantDelete(DocumentVariantDeleteAction),
}

impl<D, P> Action<D, P> {
    /// Whether this is a release action (a request may not mix release and
    /// document actions: 400).
    pub fn is_release(&self) -> bool {
        matches!(
            self,
            Self::ReleaseCreate(_)
                | Self::ReleaseEdit(_)
                | Self::ReleasePublish(_)
                | Self::ReleaseArchive(_)
                | Self::ReleaseUnarchive(_)
                | Self::ReleaseUnschedule(_)
                | Self::ReleaseDelete(_)
                | Self::ReleaseSchedule(_)
                | Self::ReleaseImport(_)
        )
    }

    /// Whether this is a content variant definition or document variant action.
    pub fn is_variant(&self) -> bool {
        matches!(
            self,
            Self::VariantDefinitionCreate(_)
                | Self::VariantDefinitionEdit(_)
                | Self::VariantDefinitionDelete(_)
                | Self::DocumentVariantCreate(_)
                | Self::DocumentVariantEdit(_)
                | Self::DocumentVariantPublish(_)
                | Self::DocumentVariantUnpublish(_)
                | Self::DocumentVariantDelete(_)
        )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn parse(wire: serde_json::Value) -> Result<ActionsRequest, serde_json::Error> {
        serde_json::from_value(wire)
    }

    #[test]
    fn studio_publish_round_trips() {
        let wire = json!({"actions": [{"actionType": "sanity.action.document.publish",
            "draftId": "drafts.a", "publishedId": "a", "ifPublishedRevisionId": "r1"}],
            "transactionId": "tx1"});
        let request = parse(wire.clone()).unwrap();
        assert!(
            matches!(&request.actions[0], Action::Publish(p) if p.if_draft_revision_id.is_none())
        );
        assert_eq!(serde_json::to_value(&request).unwrap(), wire);
    }

    #[test]
    fn version_id_is_accepted_for_draft_id() {
        let request = parse(
            json!({"actions": [{"actionType": "sanity.action.document.edit",
            "versionId": "versions.r1.a", "publishedId": "a", "patch": {"set": {"x": 1}}}]}),
        )
        .unwrap();
        let Action::Edit(edit) = &request.actions[0] else {
            panic!("{request:?}")
        };
        assert_eq!(
            edit.version_id.as_ref().unwrap().to_string(),
            "versions.r1.a"
        );
        assert_eq!(edit.draft_id, None);
    }

    #[test]
    fn unknown_fields_and_action_types_are_refused() {
        assert!(
            parse(json!({"actions": [], "visibility": "sync", "extra": 1})).is_err(),
            "unknown body field"
        );
        assert!(
            parse(
                json!({"actions": [{"actionType": "sanity.action.document.unpublish",
                "draftId": "drafts.a", "publishedId": "a", "x": 1}]})
            )
            .is_err(),
            "unknown action field"
        );
        assert!(
            parse(json!({"actions": [{"actionType": "sanity.action.nope"}]})).is_err(),
            "unknown action type"
        );
    }

    #[test]
    fn release_actions_parse_and_are_told_apart() {
        let request = parse(json!({"actions": [
            {"actionType": "sanity.action.release.archive", "releaseId": "r1"},
            {"actionType": "sanity.action.document.version.discard", "versionId": "versions.r1.a"}
        ]}))
        .unwrap();
        assert!(request.actions[0].is_release());
        assert!(!request.actions[1].is_release());
    }

    #[test]
    fn response_is_the_transaction_id_only() {
        let response = ActionsResponse {
            transaction_id: Some("tx1".parse().unwrap()),
        };
        assert_eq!(
            serde_json::to_value(response).unwrap(),
            json!({"transactionId": "tx1"})
        );
        // Nothing changed (oracle `document-actions`): `{}`.
        let none = ActionsResponse {
            transaction_id: None,
        };
        assert_eq!(serde_json::to_value(none).unwrap(), json!({}));
    }

    #[test]
    fn variant_definition_and_document_actions_round_trip() {
        let wire = json!({"actions": [
            {
                "actionType": "sanity.action.variant.definition.create",
                "variantId": "Ab12cd34",
                "conditions": {"audience": "loyal"},
                "priority": 0,
                "metadata": {"title": "Loyal customers"}
            },
            {
                "actionType": "sanity.action.variant.definition.edit",
                "variantId": "Ab12cd34",
                "patch": {"set": {"priority": 10}},
                "ifRevisionId": "r1"
            },
            {
                "actionType": "sanity.action.variant.definition.delete",
                "variantId": "Ab12cd34"
            },
            {
                "actionType": "sanity.action.document.variant.create",
                "publishedId": "doc1",
                "variantId": "Ab12cd34",
                "bundleId": "drafts",
                "baseId": "doc1",
                "ifBaseRevisionId": "r1"
            },
            {
                "actionType": "sanity.action.document.variant.edit",
                "publishedId": "doc1",
                "variantId": "Ab12cd34",
                "bundleId": "drafts",
                "patch": {"set": {"title": "Hi"}}
            },
            {
                "actionType": "sanity.action.document.variant.publish",
                "publishedId": "doc1",
                "variantId": "Ab12cd34",
                "bundleId": "drafts",
                "ifVersionRevisionId": "r2",
                "ifPublishedVariantRevisionId": "r1"
            },
            {
                "actionType": "sanity.action.document.variant.unpublish",
                "publishedId": "doc1",
                "variantId": "Ab12cd34"
            },
            {
                "actionType": "sanity.action.document.variant.delete",
                "publishedId": "doc1",
                "variantId": "Ab12cd34",
                "bundleId": "drafts",
                "purge": false
            }
        ]});
        let request = parse(wire.clone()).unwrap();
        assert!(request.actions.iter().all(Action::is_variant));
        assert!(request.actions.iter().all(|a| !a.is_release()));
        assert_eq!(serde_json::to_value(&request).unwrap(), wire);
    }

    #[test]
    fn variant_publish_rejects_if_source_revision_id() {
        let rejected = json!({"actions": [{
            "actionType": "sanity.action.document.variant.publish",
            "publishedId": "doc1",
            "variantId": "Ab12cd34",
            "bundleId": "drafts",
            "ifSourceRevisionId": "r2"
        }]});
        assert!(
            parse(rejected).is_err(),
            "hosted Content Lake rejects ifSourceRevisionId as an unknown field"
        );
    }
}

//! Wire variant actions (`liberty_wire::actions::*Variant*`) as typed
//! [`liberty_mutate::VariantAction`]s (M5-F1/V2).

use liberty_core::{ReleaseId, ReleaseIdError};
use liberty_mutate::{
    Conditions, MutationDecodeErrorKind, VariantAction, VariantBundle, VariantDocumentAction,
    VariantDocumentCreate, VariantError, decode_action_patch,
};
use liberty_value::Value;
use liberty_wire::actions::{
    DocumentVariantCreateAction, DocumentVariantDeleteAction, DocumentVariantEditAction,
    DocumentVariantPublishAction, DocumentVariantUnpublishAction, VariantDefinitionCreateAction,
    VariantDefinitionDeleteAction, VariantDefinitionEditAction,
};

use super::decode::delete_history;

/// Why one wire variant action cannot be decoded.
#[derive(Debug, thiserror::Error)]
pub(super) enum VariantDecodeError {
    /// Condition map or variant target validation failed.
    #[error(transparent)]
    Variant(#[from] VariantError),
    /// Patch decoding or compilation failed.
    #[error(transparent)]
    Patch(#[from] MutationDecodeErrorKind),
    /// `bundleId` is neither `"drafts"` nor a valid release id.
    #[error("invalid bundleId `{bundle}`: {source}")]
    InvalidBundleId {
        /// The invalid bundle id string.
        bundle: String,
        /// Why it failed to parse as a release id.
        #[source]
        source: ReleaseIdError,
    },
    /// `document.variant.create` had neither or both of `document` and `baseId`.
    #[error("document.variant.create requires either `document` or `baseId`")]
    CreateSourceForm,
}

pub(super) fn def_create(
    c: VariantDefinitionCreateAction<Value>,
) -> Result<VariantAction, VariantDecodeError> {
    let conditions = Conditions::try_from_map(c.conditions.unwrap_or_default())?;
    Ok(VariantAction::definition_create(
        c.variant_id,
        conditions,
        c.priority,
        c.metadata,
    ))
}

pub(super) fn def_edit(
    e: VariantDefinitionEditAction<Value>,
) -> Result<VariantAction, VariantDecodeError> {
    let def_id = e.variant_id.document_id();
    let patch = decode_action_patch(def_id, &e.patch)?;
    Ok(VariantAction::DefinitionEdit {
        id: e.variant_id,
        patch,
        if_revision: e.if_revision_id,
    })
}

pub(super) fn def_delete(d: VariantDefinitionDeleteAction) -> VariantAction {
    VariantAction::DefinitionDelete {
        id: d.variant_id,
        if_revision: d.if_revision_id,
    }
}

pub(super) fn doc_create(
    c: DocumentVariantCreateAction<Value>,
) -> Result<VariantAction, VariantDecodeError> {
    let bundle = parse_optional_bundle(c.bundle_id.as_deref())?;
    let source = match (c.document, c.base_id) {
        (Some(document), None) if c.if_base_revision_id.is_none() => {
            VariantDocumentCreate::Document { document }
        }
        (None, Some(base_id)) => VariantDocumentCreate::Copy {
            base_id,
            if_base_revision: c.if_base_revision_id,
        },
        _ => return Err(VariantDecodeError::CreateSourceForm),
    };
    Ok(VariantAction::Document(VariantDocumentAction::Create {
        published_id: c.published_id,
        variant_id: c.variant_id,
        bundle,
        source,
    }))
}

pub(super) fn doc_edit(
    e: DocumentVariantEditAction<Value>,
) -> Result<VariantAction, VariantDecodeError> {
    let bundle = parse_optional_bundle(e.bundle_id.as_deref())?;
    let target_id = bundle.document_id(&e.published_id, &e.variant_id)?;
    let patch = decode_action_patch(target_id, &e.patch)?;
    Ok(VariantAction::Document(VariantDocumentAction::Edit {
        published_id: e.published_id,
        variant_id: e.variant_id,
        bundle,
        patch,
    }))
}

pub(super) fn doc_publish(
    p: DocumentVariantPublishAction,
) -> Result<VariantAction, VariantDecodeError> {
    Ok(VariantAction::Document(VariantDocumentAction::Publish {
        published_id: p.published_id,
        variant_id: p.variant_id,
        bundle: parse_required_bundle(&p.bundle_id)?,
        if_version_revision: p.if_version_revision_id,
        if_published_variant_revision: p.if_published_variant_revision_id,
    }))
}

pub(super) fn doc_unpublish(
    u: DocumentVariantUnpublishAction,
) -> Result<VariantAction, VariantDecodeError> {
    Ok(VariantAction::Document(VariantDocumentAction::Unpublish {
        published_id: u.published_id,
        variant_id: u.variant_id,
        bundle: parse_optional_bundle(u.bundle_id.as_deref())?,
    }))
}

pub(super) fn doc_delete(
    d: DocumentVariantDeleteAction,
) -> Result<VariantAction, VariantDecodeError> {
    Ok(VariantAction::Document(VariantDocumentAction::Delete {
        published_id: d.published_id,
        variant_id: d.variant_id,
        bundle: parse_optional_bundle(d.bundle_id.as_deref())?,
        history: delete_history(d.purge),
    }))
}

fn parse_optional_bundle(bundle_id: Option<&str>) -> Result<VariantBundle, VariantDecodeError> {
    match bundle_id {
        None => Ok(VariantBundle::Published),
        Some(raw) => parse_required_bundle(raw),
    }
}

fn parse_required_bundle(raw: &str) -> Result<VariantBundle, VariantDecodeError> {
    if raw == "drafts" {
        return Ok(VariantBundle::Drafts);
    }
    let release: ReleaseId = raw
        .parse()
        .map_err(|source| VariantDecodeError::InvalidBundleId {
            bundle: raw.to_owned(),
            source,
        })?;
    Ok(VariantBundle::Release(release))
}
